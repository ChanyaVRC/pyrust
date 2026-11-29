//! Exception rendering: `_ExceptionPrintContext` and the lazy generators of
//! `TracebackException.format`, `format_exception_only` and
//! `_format_syntax_error`, plus `TracebackException.print` and
//! `_format_final_exc_line`.
//!
//! Every generator runs its body lazily, one `yield` per `next()`, with
//! `yield from` delegating to the iterator the source delegates to (method
//! calls go through the instance, so overriding subclasses and custom `_ctx`
//! objects behave as in CPython).

use std::collections::VecDeque;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{
    CTX_EMIT, CTX_INDENT, CTX_INIT, FORMAT_FINAL_EXC_LINE, TE_FORMAT, TE_FORMAT_EXCEPTION_ONLY,
    TE_FORMAT_SYNTAX_ERROR, TE_PRINT, bind,
};
use super::exception::note_lines;
use super::support::{
    GenBody, PyIter, SafeFunc, binop, call, call_builtin, call_method, call_method_kw, compare,
    drive, file_or_stderr, format_field, generator, getitem, global, global_attr, indent_all,
    is_py_space, isinstance, isinstance_builtin, issubclass_builtin, len, plain, print_item,
    safe_str, safe_string, set_attr, slice, small_int, text_of, truthy,
};

// ---------------------------------------------------------------------------
// `_ExceptionPrintContext`
// ---------------------------------------------------------------------------

/// `_ExceptionPrintContext.__init__(self)`.
pub(super) fn ctx_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&CTX_INIT, args)?;
    let this = bound.or_none(0);
    let seen = call_builtin(interp, "set", &[])?;
    set_attr(interp, &this, "seen", seen)?;
    set_attr(interp, &this, "exception_group_depth", Value::int(0))?;
    set_attr(interp, &this, "need_close", Value::bool_(false))?;
    Ok(Value::none())
}

/// `' ' * (2 * self.exception_group_depth)`.
fn indent_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let depth = interp.get_attr(this, "exception_group_depth")?;
    let width = binop(interp, &Value::int(2), BinaryOp::Mul, &depth)?;
    binop(interp, &Value::string(" "), BinaryOp::Mul, &width)
}

/// `_ExceptionPrintContext.indent(self)`.
pub(super) fn ctx_indent(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&CTX_INDENT, args)?;
    let this = bound.or_none(0);
    indent_of(interp, &this)
}

/// `_ExceptionPrintContext.emit(self, text_gen, margin_char=None)`.
struct Emit {
    this: Value,
    text_gen: Value,
    margin_char: Value,
    indent_str: Value,
    started: bool,
    texts: Option<PyIter>,
}

impl GenBody for Emit {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if !self.started {
            self.started = true;
            let margin_char = if self.margin_char.is_none() {
                Value::string("|")
            } else {
                self.margin_char.clone()
            };
            self.indent_str = call_method(interp, &self.this, "indent", &[])?;
            let depth = interp.get_attr(&self.this, "exception_group_depth")?;
            if truthy(interp, &depth)? {
                let margin = binop(interp, &margin_char, BinaryOp::Add, &Value::string(" "))?;
                self.indent_str = binop(interp, &self.indent_str, BinaryOp::Add, &margin)?;
            }
            let is_str = self.text_gen.as_str().is_some()
                || isinstance_builtin(interp, &self.text_gen, "str")?;
            if is_str {
                return indent_all(interp, &self.text_gen, &self.indent_str).map(Some);
            }
            self.texts = Some(PyIter::new(interp, &self.text_gen)?);
        }
        let Some(texts) = self.texts.as_ref() else {
            return Ok(None);
        };
        match texts.next(interp)? {
            Some(text) => indent_all(interp, &text, &self.indent_str).map(Some),
            None => Ok(None),
        }
    }
}

pub(super) fn ctx_emit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let mut bound = bind(&CTX_EMIT, args)?;
    Ok(generator(Emit {
        this: bound.or_none(0),
        text_gen: bound.or_none(1),
        margin_char: bound.or_none(2),
        indent_str: Value::none(),
        started: false,
        texts: None,
    }))
}

/// `iter(_ctx.emit(text))`.
fn emit(interp: &mut Interpreter, ctx: &Value, text: Value) -> Result<Option<PyIter>> {
    let lines = call_method(interp, ctx, "emit", &[text])?;
    Ok(Some(PyIter::new(interp, &lines)?))
}

// ---------------------------------------------------------------------------
// `_format_final_exc_line`
// ---------------------------------------------------------------------------

/// `"%s" % value` for one `%s` field.
fn percent_s(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let formatted = interp.eval_binary(Value::string("%s"), BinaryOp::Mod, value.clone())?;
    Ok(text_of(&formatted).unwrap_or_default())
}

/// `_format_final_exc_line(etype, value)`.
pub(super) fn final_exc_line(
    interp: &mut Interpreter,
    etype: &Value,
    value: &Value,
) -> Result<Value> {
    let valuestr = safe_str(interp, value, "exception")?;
    if value.is_none() || !truthy(interp, &valuestr)? {
        let etype = percent_s(interp, etype)?;
        return Ok(Value::string(format!("{etype}\n")));
    }
    let pair = Value::tuple(vec![etype.clone(), valuestr]);
    let line = interp.eval_binary(Value::string("%s: %s\n"), BinaryOp::Mod, pair)?;
    Ok(line)
}

pub(super) fn format_final_exc_line(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&FORMAT_FINAL_EXC_LINE, args)?;
    let etype = bound.or_none(0);
    let value = bound.or_none(1);
    final_exc_line(interp, &etype, &value)
}

// ---------------------------------------------------------------------------
// `TracebackException.format_exception_only`
// ---------------------------------------------------------------------------

enum OnlyPc {
    Start,
    Notes,
    NoteItems,
    Done,
}

/// `TracebackException.format_exception_only(self)`.
struct FormatExceptionOnly {
    this: Value,
    pc: OnlyPc,
    sub: Option<PyIter>,
    notes: Option<PyIter>,
    pending: VecDeque<Value>,
}

impl GenBody for FormatExceptionOnly {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            if let Some(value) = drive(interp, &mut self.sub)? {
                return Ok(Some(value));
            }
            match self.pc {
                OnlyPc::Start => {
                    self.pc = OnlyPc::Notes;
                    let exc_type = interp.get_attr(&self.this, "exc_type")?;
                    if exc_type.is_none() {
                        self.pc = OnlyPc::Done;
                        let text = interp.get_attr(&self.this, "_str")?;
                        return final_exc_line(interp, &Value::none(), &text).map(Some);
                    }
                    let stype = qualified_type_name(interp, &self.this)?;
                    let exc_type = interp.get_attr(&self.this, "exc_type")?;
                    if !issubclass_builtin(interp, &exc_type, "SyntaxError")? {
                        let text = interp.get_attr(&self.this, "_str")?;
                        return final_exc_line(interp, &stype, &text).map(Some);
                    }
                    let lines = call_method(interp, &self.this, "_format_syntax_error", &[stype])?;
                    self.sub = Some(PyIter::new(interp, &lines)?);
                }
                OnlyPc::Notes => {
                    self.pc = OnlyPc::Done;
                    let notes = interp.get_attr(&self.this, "__notes__")?;
                    if notes_are_sequence(interp, &notes)? {
                        let notes = interp.get_attr(&self.this, "__notes__")?;
                        self.notes = Some(PyIter::new(interp, &notes)?);
                        self.pc = OnlyPc::NoteItems;
                    } else {
                        let notes = interp.get_attr(&self.this, "__notes__")?;
                        if !notes.is_none() {
                            let shown = safe_string(
                                interp,
                                &notes,
                                &Value::string("__notes__"),
                                &SafeFunc::Repr,
                            )?;
                            let shown = format_field(interp, &shown)?;
                            return Ok(Some(Value::string(format!("{shown}\n"))));
                        }
                    }
                }
                OnlyPc::NoteItems => {
                    if let Some(line) = self.pending.pop_front() {
                        return Ok(Some(line));
                    }
                    let Some(notes) = self.notes.as_ref() else {
                        return Ok(None);
                    };
                    let Some(note) = notes.next(interp)? else {
                        self.pc = OnlyPc::Done;
                        continue;
                    };
                    let note = safe_str(interp, &note, "note")?;
                    self.pending.extend(note_lines(interp, &note)?);
                }
                OnlyPc::Done => return Ok(None),
            }
        }
    }

    fn delegate(&mut self) -> Option<&mut Option<PyIter>> {
        Some(&mut self.sub)
    }
}

/// `stype` of `format_exception_only`: `__qualname__`, prefixed with the
/// module unless it is `__main__` or `builtins`.
fn qualified_type_name(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let exc_type = interp.get_attr(this, "exc_type")?;
    let stype = interp.get_attr(&exc_type, "__qualname__")?;
    let exc_type = interp.get_attr(this, "exc_type")?;
    let mut smod = interp.get_attr(&exc_type, "__module__")?;
    let plain_module = match smod.as_str() {
        Some(name) => matches!(name, "__main__" | "builtins"),
        None => {
            let main = Value::string("__main__");
            let builtins = Value::string("builtins");
            compare(interp, &smod, BinaryOp::Eq, &main)?
                || compare(interp, &smod, BinaryOp::Eq, &builtins)?
        }
    };
    if plain_module {
        return Ok(stype);
    }
    if smod.as_str().is_none() && !isinstance_builtin(interp, &smod, "str")? {
        smod = Value::string("<unknown>");
    }
    let dotted = binop(interp, &smod, BinaryOp::Add, &Value::string("."))?;
    binop(interp, &dotted, BinaryOp::Add, &stype)
}

/// `isinstance(notes, collections.abc.Sequence) and not isinstance(notes,
/// (str, bytes))`.
fn notes_are_sequence(interp: &mut Interpreter, notes: &Value) -> Result<bool> {
    match notes.kind() {
        ValueKind::List(_) | ValueKind::Tuple(_) => return Ok(true),
        ValueKind::None | ValueKind::Str(_) | ValueKind::Bytes(_) => return Ok(false),
        _ => {}
    }
    let abc = global_attr(interp, "collections", "abc")?;
    let sequence = interp.get_attr(&abc, "Sequence")?;
    if !isinstance(interp, notes, &sequence)? {
        return Ok(false);
    }
    let str_type = super::support::builtin(interp, "str")?;
    let bytes_type = super::support::builtin(interp, "bytes")?;
    let text_types = Value::tuple(vec![str_type, bytes_type]);
    Ok(!isinstance(interp, notes, &text_types)?)
}

pub(super) fn format_exception_only(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind(&TE_FORMAT_EXCEPTION_ONLY, args)?;
    Ok(generator(FormatExceptionOnly {
        this: bound.or_none(0),
        pc: OnlyPc::Start,
        sub: None,
        notes: None,
        pending: VecDeque::new(),
    }))
}

// ---------------------------------------------------------------------------
// `TracebackException._format_syntax_error`
// ---------------------------------------------------------------------------

enum SyntaxPc {
    File,
    Text,
    Caret,
    Message,
    Done,
}

/// `TracebackException._format_syntax_error(self, stype)`.
struct FormatSyntaxError {
    this: Value,
    stype: Value,
    pc: SyntaxPc,
    filename_suffix: String,
    ltext: Value,
    spaces: Value,
}

impl GenBody for FormatSyntaxError {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            match self.pc {
                SyntaxPc::File => {
                    self.pc = SyntaxPc::Text;
                    let lineno = interp.get_attr(&self.this, "lineno")?;
                    if !lineno.is_none() {
                        let filename = interp.get_attr(&self.this, "filename")?;
                        let filename = if truthy(interp, &filename)? {
                            filename
                        } else {
                            Value::string("<string>")
                        };
                        let filename = format_field(interp, &filename)?;
                        let lineno = interp.get_attr(&self.this, "lineno")?;
                        let lineno = format_field(interp, &lineno)?;
                        return Ok(Some(Value::string(format!(
                            "  File \"{filename}\", line {lineno}\n"
                        ))));
                    }
                    let filename = interp.get_attr(&self.this, "filename")?;
                    if !filename.is_none() {
                        let filename = interp.get_attr(&self.this, "filename")?;
                        let filename = format_field(interp, &filename)?;
                        self.filename_suffix = format!(" ({filename})");
                    }
                }
                SyntaxPc::Text => {
                    self.pc = SyntaxPc::Message;
                    let text = interp.get_attr(&self.this, "text")?;
                    if text.is_none() {
                        continue;
                    }
                    let rtext = match text.as_str() {
                        Some(s) => Value::string(s.trim_end_matches('\n')),
                        None => call_method(interp, &text, "rstrip", &[Value::string("\n")])?,
                    };
                    let ltext = match rtext.as_str() {
                        Some(s) => Value::string(s.trim_start_matches([' ', '\n', '\x0c'])),
                        None => call_method(interp, &rtext, "lstrip", &[Value::string(" \n\x0c")])?,
                    };
                    let rlen = Value::int(len(interp, &rtext)?);
                    let llen = Value::int(len(interp, &ltext)?);
                    self.spaces = binop(interp, &rlen, BinaryOp::Sub, &llen)?;
                    let shown = format_field(interp, &ltext)?;
                    self.ltext = ltext;
                    self.pc = SyntaxPc::Caret;
                    return Ok(Some(Value::string(format!("    {shown}\n"))));
                }
                SyntaxPc::Caret => {
                    self.pc = SyntaxPc::Message;
                    if let Some(line) = self.caret_line(interp)? {
                        return Ok(Some(line));
                    }
                }
                SyntaxPc::Message => {
                    self.pc = SyntaxPc::Done;
                    let msg = interp.get_attr(&self.this, "msg")?;
                    let msg = if truthy(interp, &msg)? {
                        msg
                    } else {
                        Value::string("<no detail available>")
                    };
                    let stype = format_field(interp, &self.stype)?;
                    let msg = format_field(interp, &msg)?;
                    return Ok(Some(Value::string(format!(
                        "{stype}: {msg}{}\n",
                        self.filename_suffix
                    ))));
                }
                SyntaxPc::Done => return Ok(None),
            }
        }
    }
}

impl FormatSyntaxError {
    /// The caret line under the offending text, if `offset` places one.
    fn caret_line(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        let offset = interp.get_attr(&self.this, "offset")?;
        if offset.is_none() {
            return Ok(None);
        }
        let offset = interp.get_attr(&self.this, "offset")?;
        let end_offset_attr = interp.get_attr(&self.this, "end_offset")?;
        let mut end_offset = if is_none_or_zero(interp, &end_offset_attr)? {
            offset.clone()
        } else {
            interp.get_attr(&self.this, "end_offset")?
        };
        if compare(interp, &offset, BinaryOp::Eq, &end_offset)?
            || compare(interp, &end_offset, BinaryOp::Eq, &Value::int(-1))?
        {
            end_offset = binop(interp, &offset, BinaryOp::Add, &Value::int(1))?;
        }
        // Convert 1-based column offset to 0-based index into stripped text
        let one = Value::int(1);
        let colno = binop(interp, &offset, BinaryOp::Sub, &one)?;
        let colno = binop(interp, &colno, BinaryOp::Sub, &self.spaces)?;
        let end_colno = binop(interp, &end_offset, BinaryOp::Sub, &one)?;
        let end_colno = binop(interp, &end_colno, BinaryOp::Sub, &self.spaces)?;
        if !compare(interp, &colno, BinaryOp::Ge, &Value::int(0))? {
            return Ok(None);
        }
        // non-space whitespace (likes tabs) must be kept for alignment
        let caretspace = caret_space(interp, &self.ltext, &colno)?;
        let width = binop(interp, &end_colno, BinaryOp::Sub, &colno)?;
        let carets = binop(interp, &Value::string("^"), BinaryOp::Mul, &width)?;
        let carets = binop(interp, &carets, BinaryOp::Add, &Value::string("\n"))?;
        let carets = format_field(interp, &carets)?;
        Ok(Some(Value::string(format!("    {caretspace}{carets}"))))
    }
}

/// `value in {None, 0}`.
fn is_none_or_zero(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::None => return Ok(true),
        ValueKind::Int(n) => return Ok(n == 0),
        ValueKind::Bool(b) => return Ok(!b),
        _ => {}
    }
    let set = call_builtin(
        interp,
        "set",
        &[Value::list(vec![Value::none(), Value::int(0)])],
    )?;
    compare(interp, value, BinaryOp::In, &set)
}

/// `"".join((c if c.isspace() else ' ') for c in ltext[:colno])`.
fn caret_space(interp: &mut Interpreter, ltext: &Value, colno: &Value) -> Result<String> {
    if let (Some(text), Some(colno)) = (ltext.as_str().and_then(plain), small_int(colno)) {
        let take = usize::try_from(colno).unwrap_or(0);
        return Ok(text
            .chars()
            .take(take)
            .map(|c| if is_py_space(c) { c } else { ' ' })
            .collect());
    }
    let head = slice(interp, ltext, Value::none(), colno.clone())?;
    let chars = PyIter::new(interp, &head)?;
    let mut out = Vec::new();
    while let Some(c) = chars.next(interp)? {
        let space = call_method(interp, &c, "isspace", &[])?;
        out.push(if truthy(interp, &space)? {
            c
        } else {
            Value::string(" ")
        });
    }
    let joined = super::support::join(interp, "", out)?;
    Ok(text_of(&joined).unwrap_or_default())
}

pub(super) fn format_syntax_error(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind(&TE_FORMAT_SYNTAX_ERROR, args)?;
    Ok(generator(FormatSyntaxError {
        this: bound.or_none(0),
        stype: bound.or_none(1),
        pc: SyntaxPc::File,
        filename_suffix: String::new(),
        ltext: Value::none(),
        spaces: Value::int(0),
    }))
}

// ---------------------------------------------------------------------------
// `TracebackException.format`
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Pc {
    Start,
    Entry,
    AfterMessage,
    AfterHeader,
    AfterStack,
    NextEntry,
    GroupAfterHeader,
    GroupAfterStack,
    GroupBody,
    GroupItem,
    GroupAfterTitle,
    GroupAfterItem,
    GroupAfterClose,
    GroupItemEnd,
    Done,
}

/// `TracebackException.format(self, *, chain=True, _ctx=None)`.
struct Format {
    this: Value,
    chain: Value,
    ctx: Value,
    pc: Pc,
    sub: Option<PyIter>,
    /// `reversed(output)`: `(chained message or None, exception)`.
    output: Vec<(Value, Value)>,
    index: usize,
    exc: Value,
    is_toplevel: bool,
    num_excs: Value,
    n: i64,
    i: i64,
    last_exc: bool,
    truncated: bool,
}

fn assertion_error() -> PyError {
    PyError::named("AssertionError", "")
}

impl Format {
    fn depth(&self, interp: &mut Interpreter) -> Result<Value> {
        interp.get_attr(&self.ctx, "exception_group_depth")
    }

    fn add_depth(&self, interp: &mut Interpreter, delta: i64) -> Result<()> {
        let depth = self.depth(interp)?;
        let depth = binop(interp, &depth, BinaryOp::Add, &Value::int(delta))?;
        set_attr(interp, &self.ctx, "exception_group_depth", depth)
    }

    /// `if _ctx is None: _ctx = _ExceptionPrintContext()` and the chain walk.
    fn start(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.ctx.is_none() {
            let class = global("_ExceptionPrintContext")?;
            self.ctx = call(interp, class, &[])?;
        }
        let mut output = Vec::new();
        let mut exc = self.this.clone();
        if truthy(interp, &self.chain)? {
            while truthy(interp, &exc)? {
                let cause = interp.get_attr(&exc, "__cause__")?;
                let (message, chained) = if !cause.is_none() {
                    (
                        global("_cause_message")?,
                        interp.get_attr(&exc, "__cause__")?,
                    )
                } else {
                    let context = interp.get_attr(&exc, "__context__")?;
                    let suppressed = if context.is_none() {
                        true
                    } else {
                        let suppress = interp.get_attr(&exc, "__suppress_context__")?;
                        truthy(interp, &suppress)?
                    };
                    if suppressed {
                        (Value::none(), Value::none())
                    } else {
                        (
                            global("_context_message")?,
                            interp.get_attr(&exc, "__context__")?,
                        )
                    }
                };
                output.push((message, exc));
                exc = chained;
            }
        } else {
            output.push((Value::none(), exc));
        }
        output.reverse();
        self.output = output;
        self.index = 0;
        Ok(())
    }

    fn emit(&self, interp: &mut Interpreter, text: Value) -> Result<Option<PyIter>> {
        emit(interp, &self.ctx, text)
    }

    /// `_ctx.emit(exc.stack.format())`.
    fn emit_stack(&self, interp: &mut Interpreter) -> Result<Option<PyIter>> {
        let stack = interp.get_attr(&self.exc, "stack")?;
        let lines = call_method(interp, &stack, "format", &[])?;
        self.emit(interp, lines)
    }

    /// `_ctx.emit(exc.format_exception_only())`.
    fn emit_only(&self, interp: &mut Interpreter) -> Result<Option<PyIter>> {
        let lines = call_method(interp, &self.exc, "format_exception_only", &[])?;
        self.emit(interp, lines)
    }

    /// One line of the group box: `_ctx.indent() + text`.
    fn boxed(&self, interp: &mut Interpreter, text: &str) -> Result<Value> {
        let indent = call_method(interp, &self.ctx, "indent", &[])?;
        binop(interp, &indent, BinaryOp::Add, &Value::string(text))
    }

    fn run(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            if let Some(value) = drive(interp, &mut self.sub)? {
                return Ok(Some(value));
            }
            match self.pc {
                Pc::Start => {
                    self.start(interp)?;
                    self.pc = Pc::Entry;
                }
                Pc::Entry => {
                    let Some((message, exc)) = self.output.get(self.index).cloned() else {
                        self.pc = Pc::Done;
                        continue;
                    };
                    self.exc = exc;
                    self.pc = Pc::AfterMessage;
                    if !message.is_none() {
                        self.sub = self.emit(interp, message)?;
                    }
                }
                Pc::AfterMessage => {
                    let exceptions = interp.get_attr(&self.exc, "exceptions")?;
                    if exceptions.is_none() {
                        let stack = interp.get_attr(&self.exc, "stack")?;
                        if truthy(interp, &stack)? {
                            self.pc = Pc::AfterHeader;
                            self.sub = self.emit(
                                interp,
                                Value::string("Traceback (most recent call last):\n"),
                            )?;
                        } else {
                            self.pc = Pc::AfterStack;
                        }
                        continue;
                    }
                    let depth = self.depth(interp)?;
                    let max_depth = interp.get_attr(&self.this, "max_group_depth")?;
                    if compare(interp, &depth, BinaryOp::Gt, &max_depth)? {
                        // exception group, but depth exceeds limit
                        let max_depth = interp.get_attr(&self.this, "max_group_depth")?;
                        let max_depth = format_field(interp, &max_depth)?;
                        self.pc = Pc::NextEntry;
                        self.sub = self.emit(
                            interp,
                            Value::string(format!("... (max_group_depth is {max_depth})\n")),
                        )?;
                        continue;
                    }
                    // format exception group
                    let depth = self.depth(interp)?;
                    self.is_toplevel = compare(interp, &depth, BinaryOp::Eq, &Value::int(0))?;
                    if self.is_toplevel {
                        self.add_depth(interp, 1)?;
                    }
                    let stack = interp.get_attr(&self.exc, "stack")?;
                    if truthy(interp, &stack)? {
                        let margin = if self.is_toplevel {
                            Value::string("+")
                        } else {
                            Value::none()
                        };
                        let emit_fn = interp.get_attr(&self.ctx, "emit")?;
                        let lines = super::support::call_kw(
                            interp,
                            emit_fn,
                            &[Value::string(
                                "Exception Group Traceback (most recent call last):\n",
                            )],
                            &[("margin_char", margin)],
                        )?;
                        self.sub = Some(PyIter::new(interp, &lines)?);
                        self.pc = Pc::GroupAfterHeader;
                    } else {
                        self.pc = Pc::GroupAfterStack;
                    }
                }
                Pc::AfterHeader => {
                    self.pc = Pc::AfterStack;
                    self.sub = self.emit_stack(interp)?;
                }
                Pc::AfterStack => {
                    self.pc = Pc::NextEntry;
                    self.sub = self.emit_only(interp)?;
                }
                Pc::NextEntry => {
                    self.index += 1;
                    self.pc = Pc::Entry;
                }
                Pc::GroupAfterHeader => {
                    self.pc = Pc::GroupAfterStack;
                    self.sub = self.emit_stack(interp)?;
                }
                Pc::GroupAfterStack => {
                    self.pc = Pc::GroupBody;
                    self.sub = self.emit_only(interp)?;
                }
                Pc::GroupBody => {
                    let exceptions = interp.get_attr(&self.exc, "exceptions")?;
                    self.num_excs = Value::int(len(interp, &exceptions)?);
                    let width = interp.get_attr(&self.this, "max_group_width")?;
                    let n = if compare(interp, &self.num_excs, BinaryOp::Le, &width)? {
                        self.num_excs.clone()
                    } else {
                        let width = interp.get_attr(&self.this, "max_group_width")?;
                        binop(interp, &width, BinaryOp::Add, &Value::int(1))?
                    };
                    self.n = range_stop(interp, &n)?;
                    set_attr(interp, &self.ctx, "need_close", Value::bool_(false))?;
                    self.i = 0;
                    self.pc = Pc::GroupItem;
                }
                Pc::GroupItem => {
                    if self.i >= self.n {
                        if self.is_toplevel {
                            let depth = self.depth(interp)?;
                            if !compare(interp, &depth, BinaryOp::Eq, &Value::int(1))? {
                                return Err(assertion_error());
                            }
                            set_attr(interp, &self.ctx, "exception_group_depth", Value::int(0))?;
                        }
                        self.pc = Pc::NextEntry;
                        continue;
                    }
                    let i = self.i;
                    self.last_exc = i == self.n - 1;
                    if self.last_exc {
                        // The closing frame may be added by a recursive call
                        set_attr(interp, &self.ctx, "need_close", Value::bool_(true))?;
                    }
                    let width = interp.get_attr(&self.this, "max_group_width")?;
                    self.truncated = if width.is_none() {
                        false
                    } else {
                        let width = interp.get_attr(&self.this, "max_group_width")?;
                        compare(interp, &Value::int(i), BinaryOp::Ge, &width)?
                    };
                    let title = if self.truncated {
                        "...".to_string()
                    } else {
                        (i + 1).to_string()
                    };
                    let corner = if i == 0 { "+-" } else { "  " };
                    let line = self.boxed(
                        interp,
                        &format!("{corner}+---------------- {title} ----------------\n"),
                    )?;
                    self.pc = Pc::GroupAfterTitle;
                    return Ok(Some(line));
                }
                Pc::GroupAfterTitle => {
                    self.add_depth(interp, 1)?;
                    self.pc = Pc::GroupAfterItem;
                    if self.truncated {
                        let width = interp.get_attr(&self.this, "max_group_width")?;
                        let remaining = binop(interp, &self.num_excs, BinaryOp::Sub, &width)?;
                        let plural = if compare(interp, &remaining, BinaryOp::Gt, &Value::int(1))? {
                            "s"
                        } else {
                            ""
                        };
                        let remaining = format_field(interp, &remaining)?;
                        self.sub = self.emit(
                            interp,
                            Value::string(format!("and {remaining} more exception{plural}\n")),
                        )?;
                    } else {
                        let exceptions = interp.get_attr(&self.exc, "exceptions")?;
                        let item = getitem(interp, &exceptions, Value::int(self.i))?;
                        let lines = call_method_kw(
                            interp,
                            &item,
                            "format",
                            &[],
                            &[("chain", self.chain.clone()), ("_ctx", self.ctx.clone())],
                        )?;
                        self.sub = Some(PyIter::new(interp, &lines)?);
                    }
                }
                Pc::GroupAfterItem => {
                    self.pc = Pc::GroupItemEnd;
                    if self.last_exc {
                        let need_close = interp.get_attr(&self.ctx, "need_close")?;
                        if truthy(interp, &need_close)? {
                            let line =
                                self.boxed(interp, "+------------------------------------\n")?;
                            self.pc = Pc::GroupAfterClose;
                            return Ok(Some(line));
                        }
                    }
                }
                Pc::GroupAfterClose => {
                    set_attr(interp, &self.ctx, "need_close", Value::bool_(false))?;
                    self.pc = Pc::GroupItemEnd;
                }
                Pc::GroupItemEnd => {
                    self.add_depth(interp, -1)?;
                    self.i += 1;
                    self.pc = Pc::GroupItem;
                }
                Pc::Done => return Ok(None),
            }
        }
    }
}

/// The stop of `range(n)`.
fn range_stop(interp: &mut Interpreter, n: &Value) -> Result<i64> {
    if let Some(n) = small_int(n) {
        return Ok(n);
    }
    let index = interp.load_module("operator")?;
    let index = interp.get_attr(&index, "index")?;
    let n = call(interp, index, std::slice::from_ref(n))?;
    small_int(&n).ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t".to_string(),
        )
    })
}

impl GenBody for Format {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        let _frame = interp.enter_native_frame()?;
        self.run(interp)
    }

    fn delegate(&mut self) -> Option<&mut Option<PyIter>> {
        Some(&mut self.sub)
    }
}

pub(super) fn format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let mut bound = bind(&TE_FORMAT, args)?;
    Ok(generator(Format {
        this: bound.or_none(0),
        chain: bound.or_true(1),
        ctx: bound.or_none(2),
        pc: Pc::Start,
        sub: None,
        output: Vec::new(),
        index: 0,
        exc: Value::none(),
        is_toplevel: false,
        num_excs: Value::int(0),
        n: 0,
        i: 0,
        last_exc: false,
        truncated: false,
    }))
}

/// `TracebackException.print(self, *, file=None, chain=True)`.
pub(super) fn print(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&TE_PRINT, args)?;
    let this = bound.or_none(0);
    let file = bound.or_none(1);
    let chain = bound.or_true(2);
    let file = file_or_stderr(interp, file)?;
    let lines = call_method_kw(interp, &this, "format", &[], &[("chain", chain)])?;
    let iter = PyIter::new(interp, &lines)?;
    while let Some(line) = iter.next(interp)? {
        print_item(interp, line, &file)?;
    }
    Ok(Value::none())
}
