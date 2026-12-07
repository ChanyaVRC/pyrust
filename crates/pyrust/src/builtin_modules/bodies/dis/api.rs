//! The module functions and methods of `Lib/dis.py`, with CPython's `def`
//! argument binding.  Code objects whose `co_code` is empty and that carry a
//! compiled PyRust `FnCode` are disassembled from their real PyRust
//! instructions (`fncode.rs`); every other code-like object goes through the
//! source's bytecode-string path (`bytecode.rs`).

use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::bytecode::FnCode;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::bytecode::{self, BytesArgs, BytesStream};
use super::fncode;
use super::listing::{self, BytesListing, FnCodeStream, linestarts_dict, varname_from_oparg};
use super::support::{
    self, PyIter, bind_args, binop, builtin, call, call_kw, compare, getattr_opt, hasattr, print,
    print_line, repr_of, sig, str_of, truthy, try_except, type_error, type_name, unpack,
};
use super::tables;
use crate::builtin_modules::bz2::support::swallow;
use crate::builtin_modules::json::args::Sig;

const TRY_COMPILE: Sig = sig("_try_compile", &["source", "name"], 0, &[]);
const DIS: Sig = sig(
    "dis",
    &["x"],
    1,
    &["file", "depth", "show_caches", "adaptive"],
);
const DISTB: Sig = sig("distb", &["tb"], 1, &["file", "show_caches", "adaptive"]);
const PRETTY_FLAGS: Sig = sig("pretty_flags", &["flags"], 0, &[]);
const GET_CODE_OBJECT: Sig = sig("_get_code_object", &["x"], 0, &[]);
const DEOPTOP: Sig = sig("_deoptop", &["op"], 0, &[]);
const GET_CODE_ARRAY: Sig = sig("_get_code_array", &["co", "adaptive"], 0, &[]);
const CODE_INFO: Sig = sig("code_info", &["x"], 0, &[]);
const FORMAT_CODE_INFO: Sig = sig("_format_code_info", &["co"], 0, &[]);
const SHOW_CODE: Sig = sig("show_code", &["co"], 0, &["file"]);
const DISASSEMBLE_METHOD: Sig = sig(
    "Instruction._disassemble",
    &["self", "lineno_width", "mark_as_current", "offset_width"],
    3,
    &[],
);
const GET_INSTRUCTIONS: Sig = sig(
    "get_instructions",
    &["x"],
    0,
    &["first_line", "show_caches", "adaptive"],
);
const GET_CONST_VALUE: Sig = sig("_get_const_value", &["op", "arg", "co_consts"], 0, &[]);
const GET_CONST_INFO: Sig = sig("_get_const_info", &["op", "arg", "co_consts"], 0, &[]);
const GET_NAME_INFO: Sig = Sig {
    qualname: "_get_name_info",
    params: &["name_index", "get_name"],
    defaults: 0,
    kwonly: &[],
    var_kw: true,
};
const PARSE_VARINT: Sig = sig("_parse_varint", &["iterator"], 0, &[]);
const PARSE_EXCEPTION_TABLE: Sig = sig("_parse_exception_table", &["code"], 0, &[]);
const IS_BACKWARD_JUMP: Sig = sig("_is_backward_jump", &["op"], 0, &[]);
const GET_INSTRUCTIONS_BYTES: Sig = sig(
    "_get_instructions_bytes",
    &[
        "code",
        "varname_from_oparg",
        "names",
        "co_consts",
        "linestarts",
        "line_offset",
        "exception_entries",
        "co_positions",
        "show_caches",
    ],
    8,
    &[],
);
const DISASSEMBLE: Sig = sig(
    "disassemble",
    &["co", "lasti"],
    1,
    &["file", "show_caches", "adaptive"],
);
const DISASSEMBLE_RECURSIVE: Sig = sig(
    "_disassemble_recursive",
    &["co"],
    0,
    &["file", "depth", "show_caches", "adaptive"],
);
const DISASSEMBLE_BYTES: Sig = sig(
    "_disassemble_bytes",
    &[
        "code",
        "lasti",
        "varname_from_oparg",
        "names",
        "co_consts",
        "linestarts",
    ],
    5,
    &[
        "file",
        "line_offset",
        "exception_entries",
        "co_positions",
        "show_caches",
    ],
);
const DISASSEMBLE_STR: Sig = Sig {
    qualname: "_disassemble_str",
    params: &["source"],
    defaults: 0,
    kwonly: &[],
    var_kw: true,
};
const UNPACK_OPARGS: Sig = sig("_unpack_opargs", &["code"], 0, &[]);
const FINDLABELS: Sig = sig("findlabels", &["code"], 0, &[]);
const FINDLINESTARTS: Sig = sig("findlinestarts", &["code"], 0, &[]);
const FIND_IMPORTS: Sig = sig("_find_imports", &["co"], 0, &[]);
const FIND_STORE_NAMES: Sig = sig("_find_store_names", &["co"], 0, &[]);
const BYTECODE_INIT: Sig = sig(
    "Bytecode.__init__",
    &["self", "x"],
    0,
    &["first_line", "current_offset", "show_caches", "adaptive"],
);
const BYTECODE_ITER: Sig = sig("Bytecode.__iter__", &["self"], 0, &[]);
const BYTECODE_REPR: Sig = sig("Bytecode.__repr__", &["self"], 0, &[]);
const FROM_TRACEBACK: Sig = sig(
    "Bytecode.from_traceback",
    &["cls", "tb"],
    0,
    &["show_caches", "adaptive"],
);
const BYTECODE_INFO: Sig = sig("Bytecode.info", &["self"], 0, &[]);
const BYTECODE_DIS: Sig = sig("Bytecode.dis", &["self"], 0, &[]);
const UNKNOWN_REPR: Sig = sig("_Unknown.__repr__", &["self"], 0, &[]);
const MAIN: Sig = sig("main", &[], 0, &[]);

fn or_value(slot: Option<Value>, default: impl FnOnce() -> Value) -> Value {
    slot.unwrap_or_else(default)
}

fn falsy() -> Value {
    Value::bool_(false)
}

// ---------------------------------------------------------------------------
// Code objects
// ---------------------------------------------------------------------------

/// `_try_compile(source, name)`: an expression first, then statements.
fn try_compile(interp: &mut Interpreter, source: &Value, name: &str) -> Result<Value> {
    let compile = builtin(interp, "compile")?;
    let attempt = try_except(interp, "SyntaxError", |interp| {
        call(
            interp,
            compile.clone(),
            &[source.clone(), Value::string(name), Value::string("eval")],
        )
    })?;
    if let Ok(code) = attempt {
        return Ok(code);
    }
    call(
        interp,
        compile,
        &[source.clone(), Value::string(name), Value::string("exec")],
    )
}

/// Methods to functions, then functions, generators, async generators and
/// coroutines to their code objects (the head of `dis` / `_get_code_object`).
fn unwrap_code_holder(interp: &mut Interpreter, x: Value) -> Result<Value> {
    let mut x = x;
    // Extract functions from methods.
    if let Some(func) = getattr_opt(interp, &x, "__func__")? {
        x = func;
    }
    // Extract compiled code objects from...
    for attr in ["__code__", "gi_code", "ag_code", "cr_code"] {
        if let Some(code) = getattr_opt(interp, &x, attr)? {
            return Ok(code);
        }
    }
    Ok(x)
}

fn cannot_disassemble(x: &Value) -> PyError {
    type_error(format!(
        "don't know how to disassemble {} objects",
        type_name(x)
    ))
}

/// `_get_code_object(x)`.
fn get_code_object(interp: &mut Interpreter, x: Value) -> Result<Value> {
    let mut x = unwrap_code_holder(interp, x)?;
    // Handle source code.
    if support::text_of(&x).is_some() {
        x = try_compile(interp, &x, "<disassembly>")?;
    }
    // By now, if we don't have a code object, we can't disassemble x.
    if hasattr(interp, &x, "co_code")? {
        return Ok(x);
    }
    Err(cannot_disassemble(&x))
}

/// `_get_code_array(co, adaptive)`; PyRust code objects have no
/// `_co_code_adaptive`, so `adaptive` falls back to `co_code`.
fn get_code_array(interp: &mut Interpreter, co: &Value, adaptive: &Value) -> Result<Value> {
    if truthy(interp, adaptive)?
        && let Some(code) = getattr_opt(interp, co, "_co_code_adaptive")?
    {
        return Ok(code);
    }
    interp.get_attr(co, "co_code")
}

/// The PyRust `FnCode` behind `co`, when its code array is empty.
fn pyrust_code(co: &Value, code_array: &Value) -> Option<Rc<FnCode>> {
    match code_array.kind() {
        ValueKind::Bytes(data)
            if data.is_empty() || pyrust_builtins::code::is_pyrust_co_code_token(data) =>
        {
            fncode::extract_fncode(co)
        }
        _ => None,
    }
}

/// Decode `fncode` with Python `repr()`s of its constants.
fn decode(interp: &mut Interpreter, fncode: &FnCode) -> fncode::Decoded {
    let mut repr = |value: &Value| {
        swallow(|| repr_of(interp, value)).unwrap_or_else(|| "<unrepresentable>".to_string())
    };
    fncode::decode(fncode, &mut repr)
}

// ---------------------------------------------------------------------------
// findlinestarts
// ---------------------------------------------------------------------------

/// The `(start, end, line)` entries of `code.co_lines()`.
enum Lines {
    Native(std::vec::IntoIter<pyrust_builtins::code::CodeLineEntry>),
    Iter(PyIter),
}

impl Lines {
    fn new(interp: &mut Interpreter, code: &Value) -> Result<Self> {
        if let Some(lines) =
            pyrust_builtins::code::with_code_state_ref(code, |state| state.lines.clone())
        {
            return Ok(Lines::Native(lines.into_iter()));
        }
        let method = interp.get_attr(code, "co_lines")?;
        let lines = call(interp, method, &[])?;
        Ok(Lines::Iter(PyIter::new(interp, &lines)?))
    }

    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<(Value, Value)>> {
        match self {
            Lines::Native(entries) => Ok(entries.next().map(|(start, _, line)| {
                (Value::int(start), line.map_or_else(Value::none, Value::int))
            })),
            Lines::Iter(iter) => {
                let Some(entry) = iter.next(interp)? else {
                    return Ok(None);
                };
                let mut items = unpack(interp, &entry, 3)?;
                let line = items.pop().unwrap_or_else(Value::none);
                Ok(Some((items.swap_remove(0), line)))
            }
        }
    }
}

/// The state of `findlinestarts(code)`.
struct LineStarts {
    code: Option<Value>,
    lines: Option<Lines>,
    lastline: Value,
}

impl LineStarts {
    fn new(code: Value) -> Self {
        LineStarts {
            code: Some(code),
            lines: None,
            lastline: Value::none(),
        }
    }

    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<(Value, Value)>> {
        if let Some(code) = self.code.take() {
            self.lines = Some(Lines::new(interp, &code)?);
        }
        let Some(lines) = self.lines.as_mut() else {
            return Ok(None);
        };
        while let Some((start, line)) = lines.next(interp)? {
            if !line.is_none() && !same_line(interp, &line, &self.lastline)? {
                self.lastline = line.clone();
                return Ok(Some((start, line)));
            }
        }
        self.lines = None;
        Ok(None)
    }
}

/// `line == lastline` (`False` against the initial `None`).
fn same_line(interp: &mut Interpreter, line: &Value, lastline: &Value) -> Result<bool> {
    if lastline.is_none() {
        return Ok(false);
    }
    Ok(!compare(interp, line, BinaryOp::Ne, lastline)?)
}

impl support::GenBody for LineStarts {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        Ok(self
            .next(interp)?
            .map(|(start, line)| Value::tuple(vec![start, line])))
    }
}

/// `dict(findlinestarts(code))`.
fn linestarts_of(interp: &mut Interpreter, code: &Value) -> Result<Value> {
    let mut starts = LineStarts::new(code.clone());
    let mut pairs = Vec::new();
    while let Some(pair) = starts.next(interp)? {
        pairs.push(pair);
    }
    linestarts_dict(interp, &pairs)
}

// ---------------------------------------------------------------------------
// Disassembly
// ---------------------------------------------------------------------------

/// `disassemble(co, lasti, file=..., show_caches=..., adaptive=...)`.
fn disassemble_code(
    interp: &mut Interpreter,
    co: &Value,
    lasti: &Value,
    file: &Value,
    show_caches: &Value,
    adaptive: &Value,
) -> Result<()> {
    let linestarts = linestarts_of(interp, co)?;
    let exception_entries = bytecode::parse_exception_table(interp, co)?;
    let code_array = get_code_array(interp, co, adaptive)?;
    if let Some(fncode) = pyrust_code(co, &code_array) {
        let decoded = decode(interp, &fncode);
        let positions = listing::co_positions(interp, co)?;
        let stream = FnCodeStream::new(decoded.rows, linestarts, Value::int(0), positions);
        return listing::disassemble_fncode(interp, stream, &decoded.handlers, lasti, file);
    }
    let varname = varname_from_oparg(interp, co)?;
    let names = interp.get_attr(co, "co_names")?;
    let co_consts = interp.get_attr(co, "co_consts")?;
    let co_positions = listing::co_positions_value(interp, co)?;
    listing::disassemble_bytes(
        interp,
        &code_array,
        BytesListing {
            lasti: lasti.clone(),
            varname_from_oparg: varname,
            names,
            co_consts,
            linestarts,
            file: file.clone(),
            line_offset: Value::int(0),
            exception_entries,
            co_positions,
            show_caches: show_caches.clone(),
        },
    )
}

/// The nested code objects `_disassemble_recursive` descends into: the code
/// objects in `co_consts`, or (PyRust keeps them out of `co_consts`) the
/// functions and classes its `FnCode` defines.
fn nested_code(interp: &mut Interpreter, co: &Value) -> Result<Vec<Value>> {
    let consts = interp.get_attr(co, "co_consts")?;
    let mut nested = Vec::new();
    let iter = PyIter::new(interp, &consts)?;
    while let Some(x) = iter.next(interp)? {
        if hasattr(interp, &x, "co_code")? {
            nested.push(x);
        }
    }
    if nested.is_empty() {
        let code_array = interp.get_attr(co, "co_code")?;
        if let Some(fncode) = pyrust_code(co, &code_array) {
            nested = fncode::nested_code_objects(&fncode);
        }
    }
    Ok(nested)
}

/// `_disassemble_recursive(co, file=..., depth=..., ...)`.
fn disassemble_recursive(
    interp: &mut Interpreter,
    co: &Value,
    file: &Value,
    depth: &Value,
    show_caches: &Value,
    adaptive: &Value,
) -> Result<()> {
    disassemble_code(interp, co, &Value::int(-1), file, show_caches, adaptive)?;
    if depth.is_none() || compare(interp, depth, BinaryOp::Gt, &Value::int(0))? {
        let depth = if depth.is_none() {
            Value::none()
        } else {
            binop(interp, depth, BinaryOp::Sub, &Value::int(1))?
        };
        for x in nested_code(interp, co)? {
            print(interp, file, &[])?;
            let title = format!("Disassembly of {}:", repr_of(interp, &x)?);
            print_line(interp, file, &title)?;
            disassemble_recursive(interp, &x, file, &depth, show_caches, adaptive)?;
        }
    }
    Ok(())
}

/// `_disassemble_bytes(code, file=file, show_caches=show_caches)` for raw
/// bytecode with no code object.
fn disassemble_raw(
    interp: &mut Interpreter,
    code: &Value,
    file: &Value,
    show_caches: &Value,
) -> Result<()> {
    listing::disassemble_bytes(
        interp,
        code,
        BytesListing {
            lasti: Value::int(-1),
            varname_from_oparg: Value::none(),
            names: Value::none(),
            co_consts: Value::none(),
            linestarts: Value::none(),
            file: file.clone(),
            line_offset: Value::int(0),
            exception_entries: Value::tuple(Vec::new()),
            co_positions: Value::none(),
            show_caches: show_caches.clone(),
        },
    )
}

/// `dis(x, file=..., depth=..., show_caches=..., adaptive=...)`.
fn dis_object(
    interp: &mut Interpreter,
    x: Value,
    file: &Value,
    depth: &Value,
    show_caches: &Value,
    adaptive: &Value,
) -> Result<()> {
    if x.is_none() {
        return distb_impl(interp, Value::none(), file, show_caches, adaptive);
    }
    let x = unwrap_code_holder(interp, x)?;
    // Perform the disassembly.
    if hasattr(interp, &x, "__dict__")? {
        // Class or module
        let namespace = interp.get_attr(&x, "__dict__")?;
        let items = interp.get_attr(&namespace, "items")?;
        let items = call(interp, items, &[])?;
        let sorted = builtin(interp, "sorted")?;
        let items = call(interp, sorted, &[items])?;
        let have_code = support::global("_have_code")?;
        let isinstance = builtin(interp, "isinstance")?;
        let entries = PyIter::new(interp, &items)?;
        while let Some(entry) = entries.next(interp)? {
            let mut pair = unpack(interp, &entry, 2)?;
            let x1 = pair.pop().unwrap_or_else(Value::none);
            let name = pair.pop().unwrap_or_else(Value::none);
            let is_code = call(interp, isinstance.clone(), &[x1.clone(), have_code.clone()])?;
            if truthy(interp, &is_code)? {
                let title = format!("Disassembly of {}:", str_of(interp, &name)?);
                print_line(interp, file, &title)?;
                let result = try_except(interp, "TypeError", |interp| {
                    dis_object(interp, x1, file, depth, show_caches, adaptive)
                })?;
                if let Err(error) = result {
                    let msg = interp.materialize_pyerror(error)?;
                    print(interp, file, &[Value::string("Sorry:"), msg])?;
                }
                print(interp, file, &[])?;
            }
        }
        Ok(())
    } else if hasattr(interp, &x, "co_code")? {
        // Code object
        disassemble_recursive(interp, &x, file, depth, show_caches, adaptive)
    } else if support::is_bytes_like(&x) {
        // Raw bytecode
        disassemble_raw(interp, &x, file, show_caches)
    } else if support::text_of(&x).is_some() {
        // Source code
        let code = try_compile(interp, &x, "<dis>")?;
        disassemble_recursive(interp, &code, file, depth, show_caches, adaptive)
    } else {
        Err(cannot_disassemble(&x))
    }
}

/// PyRust's frames rebuilt from a traceback may carry a lightweight code
/// object without the compiled `FnCode`; use the live function's
/// `__code__` instead when the frame's globals name it (same file).
fn tb_code_object(interp: &mut Interpreter, tb: &Value) -> Result<Value> {
    let frame = interp.get_attr(tb, "tb_frame")?;
    let co = interp.get_attr(&frame, "f_code")?;
    let code_array = interp.get_attr(&co, "co_code")?;
    if truthy(interp, &code_array)? || fncode::extract_fncode(&co).is_some() {
        return Ok(co);
    }
    let name = interp.get_attr(&co, "co_name")?;
    let Some(name_text) = support::text_of(&name) else {
        return Ok(co);
    };
    if name_text.is_empty() || name_text == "<module>" {
        return Ok(co);
    }
    let globals = interp.get_attr(&frame, "f_globals")?;
    let get = interp.get_attr(&globals, "get")?;
    let candidate = call(interp, get, &[name])?;
    let Some(cand_code) = getattr_opt(interp, &candidate, "__code__")? else {
        return Ok(co);
    };
    if cand_code.is_none() || fncode::extract_fncode(&cand_code).is_none() {
        return Ok(co);
    }
    let cand_file = interp.get_attr(&cand_code, "co_filename")?;
    let file = interp.get_attr(&co, "co_filename")?;
    if compare(interp, &cand_file, BinaryOp::Eq, &file)? {
        return Ok(cand_code);
    }
    Ok(co)
}

/// `while tb.tb_next: tb = tb.tb_next`.
fn last_traceback(interp: &mut Interpreter, tb: Value) -> Result<Value> {
    let mut tb = tb;
    loop {
        let next = interp.get_attr(&tb, "tb_next")?;
        if !truthy(interp, &next)? {
            return Ok(tb);
        }
        tb = next;
    }
}

/// `distb(tb, file=..., show_caches=..., adaptive=...)`.
fn distb_impl(
    interp: &mut Interpreter,
    tb: Value,
    file: &Value,
    show_caches: &Value,
    adaptive: &Value,
) -> Result<()> {
    let tb = if tb.is_none() {
        let sys = interp.load_module("sys")?;
        let found = try_except(interp, "AttributeError", |interp| {
            if hasattr(interp, &sys, "last_exc")? {
                let exc = interp.get_attr(&sys, "last_exc")?;
                interp.get_attr(&exc, "__traceback__")
            } else {
                interp.get_attr(&sys, "last_traceback")
            }
        })?;
        let tb = match found {
            Ok(tb) => tb,
            Err(context) => {
                let error = PyError::named(
                    "RuntimeError",
                    "no last traceback to disassemble".to_string(),
                );
                return Err(support::raise_from_none(interp, error, context));
            }
        };
        last_traceback(interp, tb)?
    } else {
        tb
    };
    let co = tb_code_object(interp, &tb)?;
    let lasti = interp.get_attr(&tb, "tb_lasti")?;
    disassemble_code(interp, &co, &lasti, file, show_caches, adaptive)
}

// ---------------------------------------------------------------------------
// Instruction iterators
// ---------------------------------------------------------------------------

/// The `Instruction` stream of code object `co` (`get_instructions` /
/// `Bytecode.__iter__`).
fn instructions_of(
    interp: &mut Interpreter,
    co: &Value,
    linestarts: Value,
    line_offset: Value,
    exception_entries: Value,
    show_caches: &Value,
    adaptive: &Value,
) -> Result<Value> {
    let code_array = get_code_array(interp, co, adaptive)?;
    if let Some(fncode) = pyrust_code(co, &code_array) {
        let decoded = decode(interp, &fncode);
        let positions = listing::co_positions(interp, co)?;
        let stream = FnCodeStream::new(decoded.rows, linestarts, line_offset, positions);
        return Ok(listing::instruction_generator(stream));
    }
    let varname = varname_from_oparg(interp, co)?;
    let names = interp.get_attr(co, "co_names")?;
    let co_consts = interp.get_attr(co, "co_consts")?;
    let co_positions = listing::co_positions_value(interp, co)?;
    Ok(listing::instruction_generator(BytesStream::new(
        BytesArgs {
            code: code_array,
            varname_from_oparg: varname,
            names,
            co_consts,
            linestarts,
            line_offset,
            exception_entries,
            co_positions,
            show_caches: show_caches.clone(),
        },
    )))
}

/// `first_line - co.co_firstlineno` (or `0`).
fn line_offset_of(interp: &mut Interpreter, co: &Value, first_line: &Value) -> Result<Value> {
    if first_line.is_none() {
        return Ok(Value::int(0));
    }
    let firstlineno = interp.get_attr(co, "co_firstlineno")?;
    binop(interp, first_line, BinaryOp::Sub, &firstlineno)
}

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

pub(super) fn try_compile_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&TRY_COMPILE, args)?;
    let source = bound.take_or_none(0);
    let name = bound.take_or_none(1);
    let compile = builtin(interp, "compile")?;
    let attempt = try_except(interp, "SyntaxError", |interp| {
        call(
            interp,
            compile.clone(),
            &[source.clone(), name.clone(), Value::string("eval")],
        )
    })?;
    match attempt {
        Ok(code) => Ok(code),
        Err(_) => call(interp, compile, &[source, name, Value::string("exec")]),
    }
}

pub(super) fn dis_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&DIS, args)?;
    let x = bound.take_or_none(0);
    let file = bound.take_or_none(1);
    let depth = bound.take_or_none(2);
    let show_caches = or_value(bound.take(3), falsy);
    let adaptive = or_value(bound.take(4), falsy);
    dis_object(interp, x, &file, &depth, &show_caches, &adaptive)?;
    Ok(Value::none())
}

pub(super) fn distb_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&DISTB, args)?;
    let tb = bound.take_or_none(0);
    let file = bound.take_or_none(1);
    let show_caches = or_value(bound.take(2), falsy);
    let adaptive = or_value(bound.take(3), falsy);
    distb_impl(interp, tb, &file, &show_caches, &adaptive)?;
    Ok(Value::none())
}

pub(super) fn pretty_flags_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&PRETTY_FLAGS, args)?;
    let flags = bound.take_or_none(0);
    Ok(Value::string(listing::pretty_flags(interp, &flags)?))
}

pub(super) fn get_code_object_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&GET_CODE_OBJECT, args)?;
    get_code_object(interp, bound.take_or_none(0))
}

pub(super) fn deoptop_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let mut bound = bind_args(&DEOPTOP, args)?;
    let op = bound.take_or_none(0);
    let code = match op.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        _ => {
            return Err(type_error(format!(
                "list indices must be integers or slices, not {}",
                type_name(&op)
            )));
        }
    };
    let deop = bytecode::deoptop(code)?;
    // `op` itself comes back when it is not a specialized instruction.
    Ok(if deop == code { op } else { Value::int(deop) })
}

pub(super) fn get_code_array_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&GET_CODE_ARRAY, args)?;
    let co = bound.take_or_none(0);
    let adaptive = bound.take_or_none(1);
    get_code_array(interp, &co, &adaptive)
}

pub(super) fn code_info_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&CODE_INFO, args)?;
    let co = get_code_object(interp, bound.take_or_none(0))?;
    Ok(Value::string(listing::format_code_info(interp, &co)?))
}

pub(super) fn format_code_info_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&FORMAT_CODE_INFO, args)?;
    let co = bound.take_or_none(0);
    Ok(Value::string(listing::format_code_info(interp, &co)?))
}

pub(super) fn show_code_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&SHOW_CODE, args)?;
    let co = bound.take_or_none(0);
    let file = bound.take_or_none(1);
    let code_info = support::global("code_info")?;
    let text = call(interp, code_info, &[co])?;
    print(interp, &file, &[text])?;
    Ok(Value::none())
}

pub(super) fn get_instructions_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&GET_INSTRUCTIONS, args)?;
    let x = bound.take_or_none(0);
    let first_line = bound.take_or_none(1);
    let show_caches = or_value(bound.take(2), falsy);
    let adaptive = or_value(bound.take(3), falsy);
    let co = get_code_object(interp, x)?;
    let linestarts = linestarts_of(interp, &co)?;
    let line_offset = line_offset_of(interp, &co, &first_line)?;
    instructions_of(
        interp,
        &co,
        linestarts,
        line_offset,
        Value::tuple(Vec::new()),
        &show_caches,
        &adaptive,
    )
}

pub(super) fn get_const_value_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&GET_CONST_VALUE, args)?;
    let op = bound.take_or_none(0);
    let arg = bound.take_or_none(1);
    let co_consts = bound.take_or_none(2);
    bytecode::get_const_value(interp, &op, &arg, &co_consts)
}

pub(super) fn get_const_info_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&GET_CONST_INFO, args)?;
    let op = bound.take_or_none(0);
    let arg = bound.take_or_none(1);
    let co_consts = bound.take_or_none(2);
    let argval = bytecode::get_const_value(interp, &op, &arg, &co_consts)?;
    let argrepr = if support::is_unknown(&argval) {
        String::new()
    } else {
        repr_of(interp, &argval)?
    };
    Ok(Value::tuple(vec![argval, Value::string(argrepr)]))
}

pub(super) fn get_name_info_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&GET_NAME_INFO, args)?;
    let name_index = bound.take_or_none(0);
    let get_name = bound.take_or_none(1);
    if get_name.is_none() {
        return Ok(Value::tuple(vec![support::unknown()?, Value::string("")]));
    }
    let extrainfo: Vec<(&str, Value)> = bound
        .var_kw
        .iter()
        .map(|(name, value)| (name.as_str(), value.clone()))
        .collect();
    let argval = call_kw(interp, get_name, &[name_index], &extrainfo)?;
    Ok(Value::tuple(vec![argval.clone(), argval]))
}

pub(super) fn parse_varint_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&PARSE_VARINT, args)?;
    let iterator = bound.take_or_none(0);
    bytecode::parse_varint(interp, &iterator)
}

pub(super) fn parse_exception_table_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&PARSE_EXCEPTION_TABLE, args)?;
    let code = bound.take_or_none(0);
    bytecode::parse_exception_table(interp, &code)
}

pub(super) fn is_backward_jump_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind_args(&IS_BACKWARD_JUMP, args)?;
    let op = bound.take_or_none(0);
    let code = match op.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        _ => {
            return Err(type_error(format!(
                "list indices must be integers or slices, not {}",
                type_name(&op)
            )));
        }
    };
    let index = tables::py_index(tables::OPNAME_LEN, code)
        .ok_or_else(|| PyError::named("IndexError", "list index out of range".to_string()))?;
    Ok(Value::bool_(tables::is_backward_jump(index as i64)))
}

/// The arguments of `_get_instructions_bytes` / `_disassemble_bytes` with
/// their defaults.
fn bytes_args(code: Value, slots: [Option<Value>; 8]) -> BytesArgs {
    let [
        varname,
        names,
        co_consts,
        linestarts,
        line_offset,
        entries,
        positions,
        show_caches,
    ] = slots;
    BytesArgs {
        code,
        varname_from_oparg: varname.unwrap_or_else(Value::none),
        names: names.unwrap_or_else(Value::none),
        co_consts: co_consts.unwrap_or_else(Value::none),
        linestarts: linestarts.unwrap_or_else(Value::none),
        line_offset: line_offset.unwrap_or_else(|| Value::int(0)),
        exception_entries: entries.unwrap_or_else(|| Value::tuple(Vec::new())),
        co_positions: positions.unwrap_or_else(Value::none),
        show_caches: show_caches.unwrap_or_else(falsy),
    }
}

pub(super) fn get_instructions_bytes_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind_args(&GET_INSTRUCTIONS_BYTES, args)?;
    let code = bound.take_or_none(0);
    let slots = std::array::from_fn(|i| bound.take(i + 1));
    Ok(listing::instruction_generator(BytesStream::new(
        bytes_args(code, slots),
    )))
}

pub(super) fn disassemble_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&DISASSEMBLE, args)?;
    let co = bound.take_or_none(0);
    let lasti = or_value(bound.take(1), || Value::int(-1));
    let file = bound.take_or_none(2);
    let show_caches = or_value(bound.take(3), falsy);
    let adaptive = or_value(bound.take(4), falsy);
    disassemble_code(interp, &co, &lasti, &file, &show_caches, &adaptive)?;
    Ok(Value::none())
}

pub(super) fn disassemble_recursive_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&DISASSEMBLE_RECURSIVE, args)?;
    let co = bound.take_or_none(0);
    let file = bound.take_or_none(1);
    let depth = bound.take_or_none(2);
    let show_caches = or_value(bound.take(3), falsy);
    let adaptive = or_value(bound.take(4), falsy);
    disassemble_recursive(interp, &co, &file, &depth, &show_caches, &adaptive)?;
    Ok(Value::none())
}

pub(super) fn disassemble_bytes_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&DISASSEMBLE_BYTES, args)?;
    let code = bound.take_or_none(0);
    let lasti = or_value(bound.take(1), || Value::int(-1));
    let varname = bound.take(2);
    let names = bound.take(3);
    let co_consts = bound.take(4);
    let linestarts = bound.take(5);
    let file = bound.take_or_none(6);
    let line_offset = bound.take(7);
    let entries = bound.take(8);
    let positions = bound.take(9);
    let show_caches = bound.take(10);
    let args = bytes_args(
        Value::none(),
        [
            varname,
            names,
            co_consts,
            linestarts,
            line_offset,
            entries,
            positions,
            show_caches,
        ],
    );
    listing::disassemble_bytes(
        interp,
        &code,
        BytesListing {
            lasti,
            varname_from_oparg: args.varname_from_oparg,
            names: args.names,
            co_consts: args.co_consts,
            linestarts: args.linestarts,
            file,
            line_offset: args.line_offset,
            exception_entries: args.exception_entries,
            co_positions: args.co_positions,
            show_caches: args.show_caches,
        },
    )?;
    Ok(Value::none())
}

pub(super) fn disassemble_str_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&DISASSEMBLE_STR, args)?;
    let source = bound.take_or_none(0);
    let code = try_compile(interp, &source, "<dis>")?;
    let mut forwarded = vec![ExpandedCallArg {
        name: None,
        value: code,
    }];
    forwarded.extend(bound.var_kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    disassemble_recursive_entry(interp, &forwarded)
}

pub(super) fn unpack_opargs_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind_args(&UNPACK_OPARGS, args)?;
    let code = bound.take_or_none(0);
    Ok(support::generator(bytecode::UnpackGen::new(code)))
}

pub(super) fn findlabels_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&FINDLABELS, args)?;
    let code = bound.take_or_none(0);
    let labels = bytecode::findlabels(interp, &code)?;
    Ok(Value::list(labels.into_iter().map(Value::int).collect()))
}

pub(super) fn findlinestarts_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind_args(&FINDLINESTARTS, args)?;
    let code = bound.take_or_none(0);
    Ok(support::generator(LineStarts::new(code)))
}

pub(super) fn find_imports_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind_args(&FIND_IMPORTS, args)?;
    let co = bound.take_or_none(0);
    Ok(support::generator(bytecode::FindImports::new(co)))
}

pub(super) fn find_store_names_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind_args(&FIND_STORE_NAMES, args)?;
    let co = bound.take_or_none(0);
    Ok(support::generator(bytecode::FindStoreNames::new(co)))
}

pub(super) fn main_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind_args(&MAIN, args)?;
    let argparse = interp.load_module("argparse")?;
    let parser_class = interp.get_attr(&argparse, "ArgumentParser")?;
    let parser = call(interp, parser_class, &[])?;
    let file_type = interp.get_attr(&argparse, "FileType")?;
    let file_type = call(interp, file_type, &[Value::string("rb")])?;
    let add_argument = interp.get_attr(&parser, "add_argument")?;
    call_kw(
        interp,
        add_argument,
        &[Value::string("infile")],
        &[
            ("type", file_type),
            ("nargs", Value::string("?")),
            ("default", Value::string("-")),
        ],
    )?;
    let parse_args = interp.get_attr(&parser, "parse_args")?;
    let parsed = call(interp, parse_args, &[])?;
    let infile = interp.get_attr(&parsed, "infile")?;
    // with args.infile as infile: source = infile.read()
    let enter = interp.get_attr(&infile, "__enter__")?;
    let entered = call(interp, enter, &[])?;
    let read = interp
        .get_attr(&entered, "read")
        .and_then(|read| call(interp, read, &[]));
    let exit = interp.get_attr(&infile, "__exit__")?;
    let none3 = [Value::none(), Value::none(), Value::none()];
    let source = match read {
        Ok(source) => {
            call(interp, exit, &none3)?;
            source
        }
        Err(error) => {
            let _ = swallow(|| call(interp, exit, &none3));
            return Err(error);
        }
    };
    let name = interp.get_attr(&infile, "name")?;
    let compile = builtin(interp, "compile")?;
    let code = call(interp, compile, &[source, name, Value::string("exec")])?;
    let dis = support::global("dis")?;
    call(interp, dis, &[code])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Instruction / _Unknown
// ---------------------------------------------------------------------------

pub(super) fn instruction_disassemble(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&DISASSEMBLE_METHOD, args)?;
    let instr = bound.take_or_none(0);
    let lineno_width = or_value(bound.take(1), || Value::int(3));
    let mark_as_current = or_value(bound.take(2), falsy);
    let offset_width = or_value(bound.take(3), || Value::int(4));
    listing::disassemble_method(
        interp,
        &instr,
        &lineno_width,
        &mark_as_current,
        &offset_width,
    )
}

pub(super) fn unknown_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    bind_args(&UNKNOWN_REPR, args)?;
    Ok(Value::string("<unknown>"))
}

// ---------------------------------------------------------------------------
// Bytecode
// ---------------------------------------------------------------------------

fn set(interp: &mut Interpreter, target: &Value, name: &str, value: Value) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

pub(super) fn bytecode_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&BYTECODE_INIT, args)?;
    let this = bound.take_or_none(0);
    let x = bound.take_or_none(1);
    let first_line = bound.take_or_none(2);
    let current_offset = bound.take_or_none(3);
    let show_caches = or_value(bound.take(4), falsy);
    let adaptive = or_value(bound.take(5), falsy);
    let co = get_code_object(interp, x.clone())?;
    set(interp, &this, "codeobj", co.clone())?;
    if first_line.is_none() {
        let firstlineno = interp.get_attr(&co, "co_firstlineno")?;
        set(interp, &this, "first_line", firstlineno)?;
        set(interp, &this, "_line_offset", Value::int(0))?;
    } else {
        set(interp, &this, "first_line", first_line.clone())?;
        let line_offset = line_offset_of(interp, &co, &first_line)?;
        set(interp, &this, "_line_offset", line_offset)?;
    }
    let linestarts = linestarts_of(interp, &co)?;
    set(interp, &this, "_linestarts", linestarts)?;
    set(interp, &this, "_original_object", x)?;
    set(interp, &this, "current_offset", current_offset)?;
    let entries = bytecode::parse_exception_table(interp, &co)?;
    set(interp, &this, "exception_entries", entries)?;
    set(interp, &this, "show_caches", show_caches)?;
    set(interp, &this, "adaptive", adaptive)?;
    Ok(Value::none())
}

pub(super) fn bytecode_iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&BYTECODE_ITER, args)?;
    let this = bound.take_or_none(0);
    let co = interp.get_attr(&this, "codeobj")?;
    let adaptive = interp.get_attr(&this, "adaptive")?;
    let code_array = get_code_array(interp, &co, &adaptive)?;
    if pyrust_code(&co, &code_array).is_some() {
        let linestarts = interp.get_attr(&this, "_linestarts")?;
        let line_offset = interp.get_attr(&this, "_line_offset")?;
        return instructions_of(
            interp,
            &co,
            linestarts,
            line_offset,
            Value::tuple(Vec::new()),
            &Value::bool_(false),
            &adaptive,
        );
    }
    let varname = varname_from_oparg(interp, &co)?;
    let names = interp.get_attr(&co, "co_names")?;
    let co_consts = interp.get_attr(&co, "co_consts")?;
    let linestarts = interp.get_attr(&this, "_linestarts")?;
    let line_offset = interp.get_attr(&this, "_line_offset")?;
    let exception_entries = interp.get_attr(&this, "exception_entries")?;
    let co_positions = listing::co_positions_value(interp, &co)?;
    let show_caches = interp.get_attr(&this, "show_caches")?;
    Ok(listing::instruction_generator(BytesStream::new(
        BytesArgs {
            code: code_array,
            varname_from_oparg: varname,
            names,
            co_consts,
            linestarts,
            line_offset,
            exception_entries,
            co_positions,
            show_caches,
        },
    )))
}

pub(super) fn bytecode_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&BYTECODE_REPR, args)?;
    let this = bound.take_or_none(0);
    let class = interp.get_attr(&this, "__class__")?;
    let name = interp.get_attr(&class, "__name__")?;
    let name = str_of(interp, &name)?;
    let original = interp.get_attr(&this, "_original_object")?;
    let original = repr_of(interp, &original)?;
    Ok(Value::string(format!("{name}({original})")))
}

pub(super) fn bytecode_from_traceback(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind_args(&FROM_TRACEBACK, args)?;
    let cls = bound.take_or_none(0);
    let tb = bound.take_or_none(1);
    let show_caches = or_value(bound.take(2), falsy);
    let adaptive = or_value(bound.take(3), falsy);
    let tb = last_traceback(interp, tb)?;
    let co = tb_code_object(interp, &tb)?;
    let lasti = interp.get_attr(&tb, "tb_lasti")?;
    call_kw(
        interp,
        cls,
        &[co],
        &[
            ("current_offset", lasti),
            ("show_caches", show_caches),
            ("adaptive", adaptive),
        ],
    )
}

pub(super) fn bytecode_info(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&BYTECODE_INFO, args)?;
    let this = bound.take_or_none(0);
    let co = interp.get_attr(&this, "codeobj")?;
    Ok(Value::string(listing::format_code_info(interp, &co)?))
}

pub(super) fn bytecode_dis(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind_args(&BYTECODE_DIS, args)?;
    let this = bound.take_or_none(0);
    let co = interp.get_attr(&this, "codeobj")?;
    let current_offset = interp.get_attr(&this, "current_offset")?;
    let offset = if current_offset.is_none() {
        Value::int(-1)
    } else {
        current_offset
    };
    let io = interp.load_module("io")?;
    let string_io = interp.get_attr(&io, "StringIO")?;
    let output = call(interp, string_io, &[])?;
    let adaptive = interp.get_attr(&this, "adaptive")?;
    let code_array = get_code_array(interp, &co, &adaptive)?;
    let written = if let Some(fncode) = pyrust_code(&co, &code_array) {
        let decoded = decode(interp, &fncode);
        let positions = listing::co_positions(interp, &co)?;
        let linestarts = interp.get_attr(&this, "_linestarts")?;
        let line_offset = interp.get_attr(&this, "_line_offset")?;
        let stream = FnCodeStream::new(decoded.rows, linestarts, line_offset, positions);
        listing::disassemble_fncode(interp, stream, &decoded.handlers, &offset, &output)
    } else {
        bytecode_dis_bytes(interp, &this, &co, code_array, offset, &output)
    };
    let result = written.and_then(|()| {
        let getvalue = interp.get_attr(&output, "getvalue")?;
        call(interp, getvalue, &[])
    });
    // with io.StringIO() as output: ...
    let close = interp.get_attr(&output, "close")?;
    call(interp, close, &[])?;
    result
}

fn bytecode_dis_bytes(
    interp: &mut Interpreter,
    this: &Value,
    co: &Value,
    code_array: Value,
    lasti: Value,
    output: &Value,
) -> Result<()> {
    let varname = varname_from_oparg(interp, co)?;
    let names = interp.get_attr(co, "co_names")?;
    let co_consts = interp.get_attr(co, "co_consts")?;
    let linestarts = interp.get_attr(this, "_linestarts")?;
    let line_offset = interp.get_attr(this, "_line_offset")?;
    let exception_entries = interp.get_attr(this, "exception_entries")?;
    let co_positions = listing::co_positions_value(interp, co)?;
    let show_caches = interp.get_attr(this, "show_caches")?;
    listing::disassemble_bytes(
        interp,
        &code_array,
        BytesListing {
            lasti,
            varname_from_oparg: varname,
            names,
            co_consts,
            linestarts,
            file: output.clone(),
            line_offset,
            exception_entries,
            co_positions,
            show_caches,
        },
    )
}
