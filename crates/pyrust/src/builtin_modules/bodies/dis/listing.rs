//! Instruction streams and the disassembly listing: the fields of one
//! `Instruction`, the lazy `Instruction` generators, `Instruction._disassemble`
//! and the `_disassemble_bytes` loop (for CPython bytecode strings and for
//! PyRust's own `FnCode` instructions).

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::fncode::{Handler, Row};
use super::support::{
    self, GenBody, PyIter, binop, builtin, call, compare, getattr_opt, join, len, print,
    print_line, repr_of, str_of, text_of, truthy,
};

/// `_OPNAME_WIDTH`.
pub(super) const OPNAME_WIDTH: i64 = 20;
/// `_OPARG_WIDTH`.
pub(super) const OPARG_WIDTH: i64 = 5;

/// The nine fields of one `Instruction`.
pub(super) struct Fields {
    pub(super) opname: Value,
    pub(super) opcode: Value,
    pub(super) arg: Value,
    pub(super) argval: Value,
    pub(super) argrepr: Value,
    pub(super) offset: Value,
    pub(super) starts_line: Value,
    pub(super) is_jump_target: Value,
    pub(super) positions: Value,
}

impl Fields {
    fn into_vec(self) -> Vec<Value> {
        vec![
            self.opname,
            self.opcode,
            self.arg,
            self.argval,
            self.argrepr,
            self.offset,
            self.starts_line,
            self.is_jump_target,
            self.positions,
        ]
    }
}

/// A source of instruction fields (`_get_instructions_bytes` or PyRust's
/// `FnCode` instructions).
pub(super) trait Stream: 'static {
    fn next_fields(&mut self, interp: &mut Interpreter) -> Result<Option<Fields>>;
}

struct InstructionGen<S: Stream>(S);

impl<S: Stream> GenBody for InstructionGen<S> {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self.0.next_fields(interp)? {
            Some(fields) => Ok(Some(support::instruction(interp, fields.into_vec())?)),
            None => Ok(None),
        }
    }
}

/// A generator yielding `Instruction`s from `stream`.
pub(super) fn instruction_generator(stream: impl Stream) -> Value {
    support::generator(InstructionGen(stream))
}

// ---------------------------------------------------------------------------
// Instruction._disassemble
// ---------------------------------------------------------------------------

/// The fields `Instruction._disassemble` reads.
pub(super) struct View<'a> {
    pub(super) starts_line: &'a Value,
    pub(super) is_jump_target: &'a Value,
    pub(super) offset: &'a Value,
    pub(super) opname: &'a Value,
    pub(super) arg: &'a Value,
    pub(super) argrepr: &'a Value,
}

impl<'a> View<'a> {
    pub(super) fn of(fields: &'a Fields) -> Self {
        View {
            starts_line: &fields.starts_line,
            is_jump_target: &fields.is_jump_target,
            offset: &fields.offset,
            opname: &fields.opname,
            arg: &fields.arg,
            argrepr: &fields.argrepr,
        }
    }
}

/// `text.rjust(width)` / `text.ljust(width)`, natively for a `str` and an
/// `int` width.
fn justify(interp: &mut Interpreter, text: &Value, right: bool, width: &Value) -> Result<Value> {
    if let (Some(s), ValueKind::Int(w)) = (text.as_str(), width.kind()) {
        let pad = usize::try_from(w)
            .unwrap_or(0)
            .saturating_sub(s.chars().count());
        let fill = " ".repeat(pad);
        return Ok(Value::string(if right {
            format!("{fill}{s}")
        } else {
            format!("{s}{fill}")
        }));
    }
    let method = interp.get_attr(text, if right { "rjust" } else { "ljust" })?;
    call(interp, method, std::slice::from_ref(width))
}

/// `("%%%dd" % lineno_width) % starts_line`.
fn format_lineno(interp: &mut Interpreter, width: &Value, starts_line: &Value) -> Result<Value> {
    if let (ValueKind::Int(w), ValueKind::Int(n)) = (width.kind(), starts_line.kind()) {
        let pad = usize::try_from(w.unsigned_abs()).unwrap_or(usize::MAX);
        return Ok(Value::string(if w < 0 {
            format!("{n:<pad$}")
        } else {
            format!("{n:>pad$}")
        }));
    }
    let fmt = interp.eval_binary(Value::string("%%%dd"), BinaryOp::Mod, width.clone())?;
    interp.eval_binary(fmt, BinaryOp::Mod, starts_line.clone())
}

/// Python's `str.rstrip()` whitespace.
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// `Instruction._disassemble(lineno_width, mark_as_current, offset_width)`.
pub(super) fn format_instruction(
    interp: &mut Interpreter,
    view: &View<'_>,
    lineno_width: &Value,
    mark_as_current: &Value,
    offset_width: &Value,
) -> Result<String> {
    let mut fields: Vec<Value> = Vec::with_capacity(7);
    // Column: Source code line number
    if truthy(interp, lineno_width)? {
        if !view.starts_line.is_none() {
            fields.push(format_lineno(interp, lineno_width, view.starts_line)?);
        } else {
            fields.push(binop(
                interp,
                &Value::string(" "),
                BinaryOp::Mul,
                lineno_width,
            )?);
        }
    }
    // Column: Current instruction indicator
    let current = if truthy(interp, mark_as_current)? {
        "-->"
    } else {
        "   "
    };
    fields.push(Value::string(current));
    // Column: Jump target marker
    let target = if truthy(interp, view.is_jump_target)? {
        ">>"
    } else {
        "  "
    };
    fields.push(Value::string(target));
    // Column: Instruction offset from start of code sequence
    let offset = Value::string(repr_of(interp, view.offset)?);
    fields.push(justify(interp, &offset, true, offset_width)?);
    // Column: Opcode name
    fields.push(justify(
        interp,
        view.opname,
        false,
        &Value::int(OPNAME_WIDTH),
    )?);
    // Column: Opcode argument
    if !view.arg.is_none() {
        let arg = Value::string(repr_of(interp, view.arg)?);
        fields.push(justify(interp, &arg, true, &Value::int(OPARG_WIDTH))?);
        // Column: Opcode argument details
        if truthy(interp, view.argrepr)? {
            let open = binop(interp, &Value::string("("), BinaryOp::Add, view.argrepr)?;
            fields.push(binop(interp, &open, BinaryOp::Add, &Value::string(")"))?);
        }
    }
    let joined = join(interp, " ", fields)?;
    match text_of(&joined) {
        Some(text) => Ok(text.trim_end_matches(is_py_space).to_string()),
        None => {
            let rstrip = interp.get_attr(&joined, "rstrip")?;
            let stripped = call(interp, rstrip, &[])?;
            str_of(interp, &stripped)
        }
    }
}

/// `Instruction._disassemble(self, lineno_width=3, mark_as_current=False,
/// offset_width=4)` on an arbitrary instruction object.
pub(super) fn disassemble_method(
    interp: &mut Interpreter,
    instr: &Value,
    lineno_width: &Value,
    mark_as_current: &Value,
    offset_width: &Value,
) -> Result<Value> {
    let read = |interp: &mut Interpreter, name: &str| interp.get_attr(instr, name);
    let starts_line = if truthy(interp, lineno_width)? {
        read(interp, "starts_line")?
    } else {
        Value::none()
    };
    let is_jump_target = read(interp, "is_jump_target")?;
    let offset = read(interp, "offset")?;
    let opname = read(interp, "opname")?;
    let arg = read(interp, "arg")?;
    let argrepr = if arg.is_none() {
        Value::none()
    } else {
        read(interp, "argrepr")?
    };
    let view = View {
        starts_line: &starts_line,
        is_jump_target: &is_jump_target,
        offset: &offset,
        opname: &opname,
        arg: &arg,
        argrepr: &argrepr,
    };
    let text = format_instruction(interp, &view, lineno_width, mark_as_current, offset_width)?;
    Ok(Value::string(text))
}

// ---------------------------------------------------------------------------
// Line starts
// ---------------------------------------------------------------------------

/// `linestarts.get(offset, None)` (plus `line_offset`), natively for an
/// exact `dict`.
pub(super) fn starts_line(
    interp: &mut Interpreter,
    linestarts: &Value,
    offset: i64,
    line_offset: &Value,
) -> Result<Value> {
    if linestarts.is_none() {
        return Ok(Value::none());
    }
    let key = Value::int(offset);
    let found = if matches!(linestarts.kind(), ValueKind::Dict(_)) {
        interp
            .dict_lookup_value(linestarts, &key)?
            .map_or_else(Value::none, |(_, value)| value)
    } else {
        let get = interp.get_attr(linestarts, "get")?;
        call(interp, get, &[key, Value::none()])?
    };
    if found.is_none() {
        return Ok(found);
    }
    binop(interp, &found, BinaryOp::Add, line_offset)
}

/// `dict(findlinestarts(co))` for the pairs `findlinestarts` produced.
pub(super) fn linestarts_dict(interp: &mut Interpreter, pairs: &[(Value, Value)]) -> Result<Value> {
    let dict = Value::dict(crate::value::PyDict::default());
    for (offset, line) in pairs {
        interp.dict_set_value(&dict, offset.clone(), line.clone())?;
    }
    Ok(dict)
}

/// Whether the line-number column is shown, and its width.
fn lineno_column(
    interp: &mut Interpreter,
    linestarts: &Value,
    line_offset: &Value,
) -> Result<(bool, Value)> {
    // Omit the line number column entirely if we have no line number info
    let show_lineno = truthy(interp, linestarts)?;
    let lineno_width = if show_lineno {
        let values = interp.get_attr(linestarts, "values")?;
        let values = call(interp, values, &[])?;
        let max = builtin(interp, "max")?;
        let maxlineno = call(interp, max, &[values])?;
        let maxlineno = binop(interp, &maxlineno, BinaryOp::Add, line_offset)?;
        if compare(interp, &maxlineno, BinaryOp::Ge, &Value::int(1000))? {
            let text = str_of(interp, &maxlineno)?;
            Value::int(text.chars().count() as i64)
        } else {
            Value::int(3)
        }
    } else {
        Value::int(0)
    };
    Ok((show_lineno, lineno_width))
}

/// The width of the offset column.
fn offset_column(interp: &mut Interpreter, maxoffset: &Value) -> Result<Value> {
    if compare(interp, maxoffset, BinaryOp::Ge, &Value::int(10000))? {
        let text = str_of(interp, maxoffset)?;
        Ok(Value::int(text.chars().count() as i64))
    } else {
        Ok(Value::int(4))
    }
}

/// `show_lineno and instr.starts_line is not None and instr.offset > 0`.
fn new_source_line(interp: &mut Interpreter, show_lineno: bool, fields: &Fields) -> Result<bool> {
    Ok(show_lineno
        && !fields.starts_line.is_none()
        && compare(interp, &fields.offset, BinaryOp::Gt, &Value::int(0))?)
}

// ---------------------------------------------------------------------------
// _disassemble_bytes
// ---------------------------------------------------------------------------

/// The arguments of `_disassemble_bytes` after `code`.
pub(super) struct BytesListing {
    pub(super) lasti: Value,
    pub(super) varname_from_oparg: Value,
    pub(super) names: Value,
    pub(super) co_consts: Value,
    pub(super) linestarts: Value,
    pub(super) file: Value,
    pub(super) line_offset: Value,
    pub(super) exception_entries: Value,
    pub(super) co_positions: Value,
    pub(super) show_caches: Value,
}

/// `_disassemble_bytes(code, ...)`.
pub(super) fn disassemble_bytes(
    interp: &mut Interpreter,
    code: &Value,
    listing: BytesListing,
) -> Result<()> {
    let (show_lineno, lineno_width) =
        lineno_column(interp, &listing.linestarts, &listing.line_offset)?;
    let code_len = len(interp, code)?;
    let maxoffset = binop(interp, &Value::int(code_len), BinaryOp::Sub, &Value::int(2))?;
    let offset_width = offset_column(interp, &maxoffset)?;
    let show_caches = truthy(interp, &listing.show_caches)?;
    let mut stream = super::bytecode::BytesStream::new(super::bytecode::BytesArgs {
        code: code.clone(),
        varname_from_oparg: listing.varname_from_oparg,
        names: listing.names,
        co_consts: listing.co_consts,
        linestarts: listing.linestarts,
        line_offset: listing.line_offset,
        exception_entries: listing.exception_entries.clone(),
        co_positions: listing.co_positions,
        show_caches: listing.show_caches,
    });
    while let Some(fields) = stream.next_fields(interp)? {
        if new_source_line(interp, show_lineno, &fields)? {
            print(interp, &listing.file, &[])?;
        }
        let is_current = if show_caches {
            compare(interp, &fields.offset, BinaryOp::Eq, &listing.lasti)?
        } else {
            // Each CACHE takes 2 bytes
            let caches = match fields.opcode.kind() {
                ValueKind::Int(op) => {
                    let deop = super::bytecode::deoptop(op)?;
                    super::bytecode::inline_cache_entries(deop)?
                }
                _ => 0,
            };
            let last = binop(
                interp,
                &fields.offset,
                BinaryOp::Add,
                &Value::int(2 * caches),
            )?;
            compare(interp, &fields.offset, BinaryOp::Le, &listing.lasti)?
                && compare(interp, &listing.lasti, BinaryOp::Le, &last)?
        };
        let line = format_instruction(
            interp,
            &View::of(&fields),
            &lineno_width,
            &Value::bool_(is_current),
            &offset_width,
        )?;
        print_line(interp, &listing.file, &line)?;
    }
    if truthy(interp, &listing.exception_entries)? {
        print_line(interp, &listing.file, "ExceptionTable:")?;
        let entries = PyIter::new(interp, &listing.exception_entries)?;
        while let Some(entry) = entries.next(interp)? {
            let lasti = interp.get_attr(&entry, "lasti")?;
            let lasti = if truthy(interp, &lasti)? {
                " lasti"
            } else {
                ""
            };
            let end = interp.get_attr(&entry, "end")?;
            let end = binop(interp, &end, BinaryOp::Sub, &Value::int(2))?;
            let start = interp.get_attr(&entry, "start")?;
            let target = interp.get_attr(&entry, "target")?;
            let depth = interp.get_attr(&entry, "depth")?;
            let line = format!(
                "  {} to {} -> {} [{}]{lasti}",
                format_value(interp, &start)?,
                format_value(interp, &end)?,
                format_value(interp, &target)?,
                format_value(interp, &depth)?,
            );
            print_line(interp, &listing.file, &line)?;
        }
    }
    Ok(())
}

/// `f"{value}"`.
fn format_value(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let ValueKind::Int(n) = value.kind() {
        return Ok(n.to_string());
    }
    let format = builtin(interp, "format")?;
    let text = call(interp, format, &[value.clone(), Value::string("")])?;
    str_of(interp, &text)
}

// ---------------------------------------------------------------------------
// PyRust FnCode instructions
// ---------------------------------------------------------------------------

/// Where `Positions` come from: a `co_positions()` iterator, or the code
/// object's own position table.
pub(super) enum PositionSource {
    Native(std::vec::IntoIter<pyrust_builtins::code::CodePositionEntry>),
    Iter(PyIter),
    Empty,
}

impl PositionSource {
    /// `co_positions or iter(())`.
    pub(super) fn from_value(interp: &mut Interpreter, value: &Value) -> Result<Self> {
        if !truthy(interp, value)? {
            return Ok(Self::Empty);
        }
        Ok(Self::Iter(PyIter::of(value.clone())))
    }

    /// `next(co_positions, ())`.
    pub(super) fn next_item(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self {
            Self::Native(entries) => Ok(entries.next().map(|(a, b, c, d)| {
                let opt = |v: Option<i64>| v.map_or_else(Value::none, Value::int);
                Value::tuple(vec![opt(a), opt(b), opt(c), opt(d)])
            })),
            Self::Iter(iter) => iter.next(interp),
            Self::Empty => Ok(None),
        }
    }

    /// `Positions(*next(co_positions, ()))`.
    pub(super) fn next_positions(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let item = self.next_item(interp)?;
        support::positions(interp, item)
    }
}

/// PyRust's `FnCode` instructions as an instruction stream.
pub(super) struct FnCodeStream {
    rows: std::vec::IntoIter<Row>,
    index: i64,
    linestarts: Value,
    line_offset: Value,
    positions: PositionSource,
}

impl FnCodeStream {
    pub(super) fn new(
        rows: Vec<Row>,
        linestarts: Value,
        line_offset: Value,
        positions: PositionSource,
    ) -> Self {
        FnCodeStream {
            rows: rows.into_iter(),
            index: 0,
            linestarts,
            line_offset,
            positions,
        }
    }
}

impl Stream for FnCodeStream {
    fn next_fields(&mut self, interp: &mut Interpreter) -> Result<Option<Fields>> {
        let Some(row) = self.rows.next() else {
            return Ok(None);
        };
        let offset = self.index * 2;
        self.index += 1;
        let starts_line = starts_line(interp, &self.linestarts, offset, &self.line_offset)?;
        let positions = self.positions.next_positions(interp)?;
        Ok(Some(Fields {
            opname: Value::string(row.opname),
            opcode: Value::int(row.opcode),
            arg: row.arg.map_or_else(Value::none, Value::int),
            argval: row.argval,
            argrepr: Value::string(row.argrepr),
            offset: Value::int(offset),
            starts_line,
            is_jump_target: Value::bool_(row.is_jump_target),
            positions,
        }))
    }
}

/// The disassembly listing of PyRust `FnCode` instructions, in the format
/// of `_disassemble_bytes`; the exception table lists the handler ranges.
pub(super) fn disassemble_fncode(
    interp: &mut Interpreter,
    mut stream: FnCodeStream,
    handlers: &[Handler],
    lasti: &Value,
    file: &Value,
) -> Result<()> {
    let count = stream.rows.len() as i64;
    let (show_lineno, lineno_width) =
        lineno_column(interp, &stream.linestarts, &stream.line_offset)?;
    let offset_width = offset_column(interp, &Value::int(count * 2 - 2))?;
    while let Some(fields) = stream.next_fields(interp)? {
        if new_source_line(interp, show_lineno, &fields)? {
            print(interp, file, &[])?;
        }
        // PyRust instructions carry no inline caches.
        let is_current = compare(interp, &fields.offset, BinaryOp::Eq, lasti)?;
        let line = format_instruction(
            interp,
            &View::of(&fields),
            &lineno_width,
            &Value::bool_(is_current),
            &offset_width,
        )?;
        print_line(interp, file, &line)?;
    }
    if !handlers.is_empty() {
        print_line(interp, file, "ExceptionTable:")?;
        for handler in handlers {
            let line = format!(
                "  {} to {} -> {} [0]",
                handler.start,
                handler.end - 2,
                handler.target
            );
            print_line(interp, file, &line)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// code_info / pretty_flags
// ---------------------------------------------------------------------------

/// `pretty_flags(flags)`.
pub(super) fn pretty_flags(interp: &mut Interpreter, flags: &Value) -> Result<String> {
    let names_table = support::global("COMPILER_FLAG_NAMES")?;
    let mut names: Vec<Value> = Vec::new();
    let mut flags = flags.clone();
    let mut exhausted = true;
    for i in 0..32 {
        let flag = Value::int(1i64 << i);
        let bit = binop(interp, &flags, BinaryOp::BitAnd, &flag)?;
        if truthy(interp, &bit)? {
            names.push(flag_name(interp, &names_table, &flag)?);
            flags = binop(interp, &flags, BinaryOp::BitXor, &flag)?;
            if !truthy(interp, &flags)? {
                exhausted = false;
                break;
            }
        }
    }
    if exhausted {
        names.push(hex(interp, &flags)?);
    }
    let joined = join(interp, ", ", names)?;
    str_of(interp, &joined)
}

/// `COMPILER_FLAG_NAMES.get(flag, hex(flag))`.
fn flag_name(interp: &mut Interpreter, table: &Value, flag: &Value) -> Result<Value> {
    let default = hex(interp, flag)?;
    if matches!(table.kind(), ValueKind::Dict(_)) {
        return Ok(interp
            .dict_lookup_value(table, flag)?
            .map_or(default, |(_, value)| value));
    }
    let get = interp.get_attr(table, "get")?;
    call(interp, get, &[flag.clone(), default])
}

/// `hex(value)`.
fn hex(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let ValueKind::Int(n) = value.kind() {
        return Ok(Value::string(if n < 0 {
            format!("-0x{:x}", n.unsigned_abs())
        } else {
            format!("0x{n:x}")
        }));
    }
    let hex = builtin(interp, "hex")?;
    call(interp, hex, std::slice::from_ref(value))
}

/// `"%4d: %r" % (i, value)` / `"%4d: %s" % (i, value)`.
fn numbered(interp: &mut Interpreter, i: usize, value: &Value, use_repr: bool) -> Result<String> {
    let text = if use_repr {
        repr_of(interp, value)?
    } else {
        str_of(interp, value)?
    };
    Ok(format!("{i:4}: {text}"))
}

/// `_format_code_info(co)`.
pub(super) fn format_code_info(interp: &mut Interpreter, co: &Value) -> Result<String> {
    let mut lines: Vec<String> = Vec::new();
    for (label, attr) in [
        ("Name:              ", "co_name"),
        ("Filename:          ", "co_filename"),
        ("Argument count:    ", "co_argcount"),
        ("Positional-only arguments: ", "co_posonlyargcount"),
        ("Kw-only arguments: ", "co_kwonlyargcount"),
        ("Number of locals:  ", "co_nlocals"),
        ("Stack size:        ", "co_stacksize"),
    ] {
        let value = interp.get_attr(co, attr)?;
        lines.push(format!("{label}{}", str_of(interp, &value)?));
    }
    let flags = interp.get_attr(co, "co_flags")?;
    lines.push(format!(
        "Flags:             {}",
        pretty_flags(interp, &flags)?
    ));
    for (title, attr, use_repr) in [
        ("Constants:", "co_consts", true),
        ("Names:", "co_names", false),
        ("Variable names:", "co_varnames", false),
        ("Free variables:", "co_freevars", false),
        ("Cell variables:", "co_cellvars", false),
    ] {
        let items = interp.get_attr(co, attr)?;
        if truthy(interp, &items)? {
            lines.push(title.to_string());
            let iter = PyIter::new(interp, &items)?;
            let mut i = 0usize;
            while let Some(item) = iter.next(interp)? {
                lines.push(numbered(interp, i, &item, use_repr)?);
                i += 1;
            }
        }
    }
    Ok(lines.join("\n"))
}

/// `getattr(co, '_varname_from_oparg')`, or PyRust's fallback: index into
/// `co_varnames + co_cellvars + co_freevars` (PyRust code objects have no
/// `_varname_from_oparg`).
pub(super) fn varname_from_oparg(interp: &mut Interpreter, co: &Value) -> Result<Value> {
    if let Some(method) = getattr_opt(interp, co, "_varname_from_oparg")? {
        return Ok(method);
    }
    let mut combined = Vec::new();
    for attr in ["co_varnames", "co_cellvars", "co_freevars"] {
        let items = interp.get_attr(co, attr)?;
        combined.extend(interp.collect_iterable(&items)?);
    }
    interp.get_attr(&Value::tuple(combined), "__getitem__")
}

/// `co.co_positions()`, read natively from a real code object.
pub(super) fn co_positions(interp: &mut Interpreter, co: &Value) -> Result<PositionSource> {
    if let Some(entries) =
        pyrust_builtins::code::with_code_state_ref(co, |state| state.positions.clone())
    {
        return Ok(PositionSource::Native(entries.into_iter()));
    }
    let method = interp.get_attr(co, "co_positions")?;
    let iterator = call(interp, method, &[])?;
    PositionSource::from_value(interp, &iterator)
}

/// `co.co_positions()` as a Python value (for `_get_instructions_bytes`).
pub(super) fn co_positions_value(interp: &mut Interpreter, co: &Value) -> Result<Value> {
    let method = interp.get_attr(co, "co_positions")?;
    call(interp, method, &[])
}
