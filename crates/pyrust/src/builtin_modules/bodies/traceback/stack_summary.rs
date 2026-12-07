//! `StackSummary` (a `list` of `FrameSummary` objects), the frame walkers
//! (`walk_stack`, `walk_tb`, `_walk_tb_with_full_positions`) and the PEP 657
//! caret helpers of `format_frame_summary` (`_get_code_position`,
//! `_byte_offset_to_character_offset`, `_extract_caret_anchors_from_line_segment`,
//! `_display_width`).

use std::collections::VecDeque;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, is_stop_iteration_error};
use crate::value::Value;

use super::args::{
    BYTE_OFFSET_TO_CHARACTER_OFFSET, DISPLAY_WIDTH, EXTRACT_CARET_ANCHORS, GET_CODE_POSITION,
    SS_EXTRACT, SS_EXTRACT_EXTENDED, SS_FORMAT, SS_FORMAT_FRAME_SUMMARY, SS_FROM_LIST, WALK_STACK,
    WALK_TB, WALK_TB_WITH_FULL_POSITIONS, bind,
};
use super::support::{
    GenBody, PyIter, Strip, binop, call, call_builtin, call_kw, call_method, caller_frame, compare,
    format_field, generator, getattr_opt, getitem, global, global_attr, is_py_space, isinstance,
    join, len, plain, slice, small_int, strip, truthy, try_except, unpack, with_generator,
};

/// `_RECURSIVE_CUTOFF`: also hardcoded in `traceback.c`.
pub(super) const RECURSIVE_CUTOFF: i64 = 3;

/// `_WIDE_CHAR_SPECIFIERS`.
pub(super) const WIDE_CHAR_SPECIFIERS: &str = "WF";

// ---------------------------------------------------------------------------
// Frame walkers
// ---------------------------------------------------------------------------

/// `walk_stack(f)`.
pub(super) struct WalkStack {
    f: Value,
    /// The body has not run yet (`f is None` is resolved at the first
    /// `next()`, as in the source's generator).
    fresh: bool,
    /// Frames to skip above the innermost Python frame when `f is None`.  The
    /// source skips `sys._getframe().f_back.f_back.f_back.f_back`: its own
    /// generator frame plus the three `StackSummary.extract` frames between
    /// it and `extract`'s caller.  Natively, only the frames of a Python
    /// caller that advances the generator itself are left to skip.
    hops: usize,
    yielded: bool,
}

impl GenBody for WalkStack {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.fresh {
            self.fresh = false;
            if self.f.is_none() {
                let mut f = caller_frame(interp)?;
                for _ in 0..self.hops {
                    f = interp.get_attr(&f, "f_back")?;
                }
                self.f = f;
            }
        }
        if self.yielded {
            self.f = interp.get_attr(&self.f, "f_back")?;
        }
        if self.f.is_none() {
            return Ok(None);
        }
        let lineno = interp.get_attr(&self.f, "f_lineno")?;
        self.yielded = true;
        Ok(Some(Value::tuple(vec![self.f.clone(), lineno])))
    }
}

pub(super) fn walk_stack(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let mut bound = bind(&WALK_STACK, args)?;
    Ok(generator(WalkStack {
        f: bound.or_none(0),
        fresh: true,
        hops: 3,
        yielded: false,
    }))
}

/// A `walk_stack(None)` that native `StackSummary.extract` iterates itself
/// starts at `extract`'s caller.
fn drive_walk_stack_natively(frame_gen: &Value) {
    with_generator::<WalkStack, _>(frame_gen, |slot| {
        if !slot.started()
            && let Some(body) = slot.body.as_mut()
        {
            body.hops = 0;
        }
    });
}

/// `walk_tb(tb)`.
struct WalkTb {
    tb: Value,
    yielded: bool,
}

impl GenBody for WalkTb {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.yielded {
            self.tb = interp.get_attr(&self.tb, "tb_next")?;
        }
        if self.tb.is_none() {
            return Ok(None);
        }
        let frame = interp.get_attr(&self.tb, "tb_frame")?;
        let lineno = interp.get_attr(&self.tb, "tb_lineno")?;
        self.yielded = true;
        Ok(Some(Value::tuple(vec![frame, lineno])))
    }
}

pub(super) fn walk_tb(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let mut bound = bind(&WALK_TB, args)?;
    Ok(generator(WalkTb {
        tb: bound.or_none(0),
        yielded: false,
    }))
}

/// `_walk_tb_with_full_positions(tb)`: `walk_tb` yielding the full code
/// positions `(lineno, end_lineno, colno, end_colno)`.
struct WalkTbFull {
    tb: Value,
    yielded: bool,
    /// The PEP 657 anchors the runtime recorded for each node of the chain
    /// (`(tb_lineno, col_span)`), read once from the first node.  PyRust
    /// tracebacks report `tb_lasti == -1`, so `co_positions` cannot locate
    /// the raising instruction; these spans stand in for its positions.
    spans: Option<Vec<(i64, Option<ColSpan>)>>,
    /// Index of the node `tb` points at within `spans`.
    index: usize,
}

/// `(full_start, prim_start, prim_end, full_end)`: 0-based character offsets
/// into the source line (`u32::MAX` as `full_end` marks a multi-line anchor).
type ColSpan = (u32, u32, u32, u32);

impl GenBody for WalkTbFull {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        self.advance(interp).map_err(|err| pep479(interp, err))
    }
}

impl WalkTbFull {
    fn advance(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.yielded {
            self.tb = interp.get_attr(&self.tb, "tb_next")?;
        }
        if self.tb.is_none() {
            return Ok(None);
        }
        let frame = interp.get_attr(&self.tb, "tb_frame")?;
        let code = interp.get_attr(&frame, "f_code")?;
        let lasti = interp.get_attr(&self.tb, "tb_lasti")?;
        let mut positions = code_position(interp, &code, &lasti)?;
        let spans = self.spans.get_or_insert_with(|| {
            pyrust_builtins::traceback::walk_frames_with_loc(&self.tb)
                .into_iter()
                .map(|(_, _, lineno, span)| (lineno, span))
                .collect()
        });
        let recorded = spans.get(self.index).copied();
        self.index += 1;
        if !interp.cold.runtime_config.no_debug_ranges
            && let Some((tb_lineno, Some(span))) = recorded
            && getitem(interp, &positions, Value::int(2))?.is_none()
            && let Some(found) = span_positions(interp, &code, tb_lineno, span)?
        {
            positions = found;
        }
        let first = getitem(interp, &positions, Value::int(0))?;
        self.yielded = true;
        let frame = interp.get_attr(&self.tb, "tb_frame")?;
        if first.is_none() {
            // Yield tb_lineno when co_positions does not have a line number
            // to maintain behavior with walk_tb.
            let lineno = interp.get_attr(&self.tb, "tb_lineno")?;
            let rest = slice(interp, &positions, Value::int(1), Value::none())?;
            let positions = binop(interp, &Value::tuple(vec![lineno]), BinaryOp::Add, &rest)?;
            return Ok(Some(Value::tuple(vec![frame, positions])));
        }
        Ok(Some(Value::tuple(vec![frame, positions])))
    }
}

/// The traceback walk the source runs for `extract_tb` and
/// `TracebackException`.
pub(super) fn walk_tb_full(tb: Value) -> Value {
    generator(WalkTbFull {
        tb,
        yielded: false,
        spans: None,
        index: 0,
    })
}

/// The `(lineno, end_lineno, colno, end_colno)` of a recorded caret anchor,
/// with the columns as UTF-8 byte offsets into the source line, as in
/// `co_positions`.  `None` when the source line is unavailable.
fn span_positions(
    interp: &mut Interpreter,
    code: &Value,
    tb_lineno: i64,
    (full_start, _, _, full_end): ColSpan,
) -> Result<Option<Value>> {
    let getline = global_attr(interp, "linecache", "getline")?;
    let filename = interp.get_attr(code, "co_filename")?;
    let fetched = call(interp, getline, &[filename, Value::int(tb_lineno)])?;
    let Some(line) = fetched.as_str().and_then(plain) else {
        return Ok(None);
    };
    let line = line.trim_end_matches(['\n', '\r']);
    let to_byte = |chars: u32| -> i64 {
        let chars = usize::try_from(chars).unwrap_or(usize::MAX);
        let mut bytes = 0usize;
        let mut seen = 0usize;
        for c in line.chars().take(chars) {
            bytes += c.len_utf8();
            seen += 1;
        }
        // Offsets past the end of the line count one byte per character.
        i64::try_from(bytes + (chars - seen)).unwrap_or(i64::MAX)
    };
    let (end_lineno, end_colno) = if full_end == u32::MAX {
        // The expression runs on to a later line: only its first line is
        // shown, underlined up to the end of that line.
        (tb_lineno + 1, i64::try_from(line.len()).unwrap_or(i64::MAX))
    } else {
        (tb_lineno, to_byte(full_end))
    };
    Ok(Some(Value::tuple(vec![
        Value::int(tb_lineno),
        Value::int(end_lineno),
        Value::int(to_byte(full_start)),
        Value::int(end_colno),
    ])))
}

pub(super) fn walk_tb_with_full_positions(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let mut bound = bind(&WALK_TB_WITH_FULL_POSITIONS, args)?;
    Ok(walk_tb_full(bound.or_none(0)))
}

/// PEP 479: a `StopIteration` escaping a generator body becomes
/// `RuntimeError('generator raised StopIteration')`.
fn pep479(interp: &mut Interpreter, err: PyError) -> PyError {
    if !is_stop_iteration_error(&err) {
        return err;
    }
    let replacement = PyError::named("RuntimeError", "generator raised StopIteration");
    let (Ok(cause), Ok(exc)) = (
        interp.materialize_pyerror(err),
        interp.materialize_pyerror(replacement.clone()),
    ) else {
        return replacement;
    };
    let _ = interp.assign_attr(exc.clone(), "__cause__", cause.clone());
    let _ = interp.assign_attr(exc.clone(), "__context__", cause);
    PyError::raised(exc)
}

/// `raise StopIteration`.
fn stop_iteration(interp: &mut Interpreter) -> PyError {
    if let Some(class) = crate::interpreter::lookup_exc_class("StopIteration")
        && let Ok(exc) = call(interp, Value::py_class(class), &[])
    {
        return PyError::raised(exc);
    }
    PyError::named("StopIteration", "")
}

/// `_get_code_position(code, instruction_index)`.
fn code_position(interp: &mut Interpreter, code: &Value, index: &Value) -> Result<Value> {
    if compare(interp, index, BinaryOp::Lt, &Value::int(0))? {
        return Ok(Value::tuple(vec![Value::none(); 4]));
    }
    let positions_gen = call_method(interp, code, "co_positions", &[])?;
    let start = binop(interp, index, BinaryOp::FloorDiv, &Value::int(2))?;
    let iter = match small_int(&start) {
        Some(skip) => {
            let iter = PyIter::new(interp, &positions_gen)?;
            for _ in 0..skip {
                if iter.next(interp)?.is_none() {
                    return Err(stop_iteration(interp));
                }
            }
            iter
        }
        None => {
            let islice = global_attr(interp, "itertools", "islice")?;
            let sliced = call(interp, islice, &[positions_gen, start, Value::none()])?;
            PyIter::new(interp, &sliced)?
        }
    };
    match iter.next(interp)? {
        Some(position) => Ok(position),
        None => Err(stop_iteration(interp)),
    }
}

pub(super) fn get_code_position(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&GET_CODE_POSITION, args)?;
    let code = bound.or_none(0);
    let index = bound.or_none(1);
    code_position(interp, &code, &index)
}

// ---------------------------------------------------------------------------
// StackSummary construction
// ---------------------------------------------------------------------------

/// `extended_frame_gen()` of `StackSummary.extract`.
struct ExtendedFrameGen {
    frame_gen: Value,
    iter: Option<PyIter>,
}

impl GenBody for ExtendedFrameGen {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.iter.is_none() {
            self.iter = Some(PyIter::new(interp, &self.frame_gen)?);
        }
        let Some(iter) = self.iter.as_ref() else {
            return Ok(None);
        };
        let Some(item) = iter.next(interp)? else {
            return Ok(None);
        };
        let pair = unpack(interp, &item, 2)?;
        let positions = Value::tuple(vec![
            pair[1].clone(),
            Value::none(),
            Value::none(),
            Value::none(),
        ]);
        Ok(Some(Value::tuple(vec![pair[0].clone(), positions])))
    }
}

/// `StackSummary.extract(klass, frame_gen, *, limit=None, lookup_lines=True,
/// capture_locals=False)`.
pub(super) fn extract(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&SS_EXTRACT, args)?;
    let klass = bound.or_none(0);
    let frame_gen = bound.or_none(1);
    let limit = bound.or_none(2);
    let lookup_lines = bound.or_true(3);
    let capture_locals = bound.or_false(4);
    drive_walk_stack_natively(&frame_gen);
    let extended = generator(ExtendedFrameGen {
        frame_gen,
        iter: None,
    });
    call_method_kw_values(
        interp,
        &klass,
        "_extract_from_extended_frame_gen",
        extended,
        limit,
        lookup_lines,
        capture_locals,
    )
}

fn call_method_kw_values(
    interp: &mut Interpreter,
    klass: &Value,
    name: &str,
    frame_gen: Value,
    limit: Value,
    lookup_lines: Value,
    capture_locals: Value,
) -> Result<Value> {
    let method = interp.get_attr(klass, name)?;
    call_kw(
        interp,
        method,
        &[frame_gen],
        &[
            ("limit", limit),
            ("lookup_lines", lookup_lines),
            ("capture_locals", capture_locals),
        ],
    )
}

/// `StackSummary._extract_from_extended_frame_gen(frame_gen, limit=..,
/// lookup_lines=.., capture_locals=..)` through the `StackSummary` global.
pub(super) fn extract_from_walk(
    interp: &mut Interpreter,
    frame_gen: Value,
    limit: Value,
    lookup_lines: Value,
    capture_locals: Value,
) -> Result<Value> {
    let stack_summary = global("StackSummary")?;
    call_method_kw_values(
        interp,
        &stack_summary,
        "_extract_from_extended_frame_gen",
        frame_gen,
        limit,
        lookup_lines,
        capture_locals,
    )
}

/// The frames `_extract_from_extended_frame_gen` iterates, after `limit`.
enum Frames {
    /// `frame_gen` itself; `iter()` is called when the loop starts.
    Lazy(Value),
    /// `itertools.islice(frame_gen, n)`.
    Take(PyIter, i64),
    /// `collections.deque(frame_gen, maxlen=n)`.
    Kept(VecDeque<Value>),
    /// The generic `islice` / `deque` object.
    Iter(PyIter),
}

impl Frames {
    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self {
            Self::Lazy(frame_gen) => {
                let iter = PyIter::new(interp, frame_gen)?;
                *self = Self::Iter(iter);
                self.next(interp)
            }
            Self::Take(iter, left) => {
                if *left <= 0 {
                    return Ok(None);
                }
                *left -= 1;
                iter.next(interp)
            }
            Self::Kept(items) => Ok(items.pop_front()),
            Self::Iter(iter) => iter.next(interp),
        }
    }
}

/// Apply the source's `limit` handling to `frame_gen`.
fn limited(interp: &mut Interpreter, frame_gen: Value, limit: Value) -> Result<Frames> {
    let mut limit = limit;
    if limit.is_none() {
        let sys = global("sys")?;
        limit = getattr_opt(interp, &sys, "tracebacklimit")?.unwrap_or_else(Value::none);
        if !limit.is_none() && compare(interp, &limit, BinaryOp::Lt, &Value::int(0))? {
            limit = Value::int(0);
        }
    }
    if limit.is_none() {
        return Ok(Frames::Lazy(frame_gen));
    }
    if compare(interp, &limit, BinaryOp::Ge, &Value::int(0))? {
        if let Some(n) = small_int(&limit) {
            return Ok(Frames::Take(PyIter::new(interp, &frame_gen)?, n));
        }
        let islice = global_attr(interp, "itertools", "islice")?;
        let sliced = call(interp, islice, &[frame_gen, limit])?;
        return Ok(Frames::Iter(PyIter::new(interp, &sliced)?));
    }
    if let Some(n) = small_int(&limit)
        && let Some(keep) = n.checked_neg().and_then(|k| usize::try_from(k).ok())
    {
        let iter = PyIter::new(interp, &frame_gen)?;
        let mut kept = VecDeque::with_capacity(keep.min(64));
        while let Some(item) = iter.next(interp)? {
            if kept.len() == keep {
                kept.pop_front();
            }
            kept.push_back(item);
        }
        return Ok(Frames::Kept(kept));
    }
    let deque = global_attr(interp, "collections", "deque")?;
    let maxlen = interp.eval_unary(limit, crate::ast::UnaryOp::Neg)?;
    let kept = call_kw(interp, deque, &[frame_gen], &[("maxlen", maxlen)])?;
    Ok(Frames::Iter(PyIter::new(interp, &kept)?))
}

/// `StackSummary._extract_from_extended_frame_gen(klass, frame_gen, *,
/// limit=None, lookup_lines=True, capture_locals=False)`.
pub(super) fn extract_from_extended_frame_gen(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&SS_EXTRACT_EXTENDED, args)?;
    let klass = bound.or_none(0);
    let frame_gen = bound.or_none(1);
    let limit = bound.or_none(2);
    let lookup_lines = bound.or_true(3);
    let capture_locals = bound.or_false(4);
    let mut frames = limited(interp, frame_gen, limit)?;
    let result = call(interp, klass, &[])?;
    let fnames = call_builtin(interp, "set", &[])?;
    while let Some(item) = frames.next(interp)? {
        let pair = unpack(interp, &item, 2)?;
        let f = &pair[0];
        let positions = unpack(interp, &pair[1], 4)?;
        let co = interp.get_attr(f, "f_code")?;
        let filename = interp.get_attr(&co, "co_filename")?;
        let name = interp.get_attr(&co, "co_name")?;
        call_method(interp, &fnames, "add", std::slice::from_ref(&filename))?;
        let lazycache = global_attr(interp, "linecache", "lazycache")?;
        let f_globals = interp.get_attr(f, "f_globals")?;
        call(interp, lazycache, &[filename.clone(), f_globals])?;
        // Must defer line lookups until we have called checkcache.
        let f_locals = if truthy(interp, &capture_locals)? {
            interp.get_attr(f, "f_locals")?
        } else {
            Value::none()
        };
        let frame_summary = global("FrameSummary")?;
        let [lineno, end_lineno, colno, end_colno]: [Value; 4] = positions
            .try_into()
            .map_err(|_| PyError::runtime("traceback: bad position tuple".to_string()))?;
        let summary = call_kw(
            interp,
            frame_summary,
            &[filename, lineno, name],
            &[
                ("lookup_line", Value::bool_(false)),
                ("locals", f_locals),
                ("end_lineno", end_lineno),
                ("colno", colno),
                ("end_colno", end_colno),
            ],
        )?;
        call_method(interp, &result, "append", &[summary])?;
    }
    let names = PyIter::new(interp, &fnames)?;
    while let Some(filename) = names.next(interp)? {
        let checkcache = global_attr(interp, "linecache", "checkcache")?;
        call(interp, checkcache, &[filename])?;
    }
    // If immediate lookup was desired, trigger lookups now.
    if truthy(interp, &lookup_lines)? {
        let frames = PyIter::new(interp, &result)?;
        while let Some(frame) = frames.next(interp)? {
            interp.get_attr(&frame, "line")?;
        }
    }
    Ok(result)
}

/// `StackSummary.from_list(klass, a_list)`.
pub(super) fn from_list(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&SS_FROM_LIST, args)?;
    let a_list = bound.or_none(1);
    from_list_value(interp, &a_list)
}

/// `StackSummary.from_list(a_list)` (always a plain `StackSummary`).
pub(super) fn from_list_value(interp: &mut Interpreter, a_list: &Value) -> Result<Value> {
    let stack_summary = global("StackSummary")?;
    let result = call(interp, stack_summary, &[])?;
    let frames = PyIter::new(interp, a_list)?;
    while let Some(frame) = frames.next(interp)? {
        let frame_summary = global("FrameSummary")?;
        if isinstance(interp, &frame, &frame_summary)? {
            call_method(interp, &result, "append", &[frame])?;
        } else {
            let fields = unpack(interp, &frame, 4)?;
            let frame_summary = global("FrameSummary")?;
            let summary = call_kw(
                interp,
                frame_summary,
                &fields[..3],
                &[("line", fields[3].clone())],
            )?;
            call_method(interp, &result, "append", &[summary])?;
        }
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

/// `_byte_offset_to_character_offset(str, offset)`.
fn byte_offset_to_char_offset(
    interp: &mut Interpreter,
    text: &Value,
    offset: &Value,
) -> Result<Value> {
    if let (Some(s), Some(off)) = (text.as_str().and_then(plain), small_int(offset)) {
        let bytes = s.as_bytes();
        let n = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
        let cut = if off < 0 {
            (n + off).max(0)
        } else {
            off.min(n)
        };
        let cut = usize::try_from(cut).unwrap_or(0);
        let decoded = String::from_utf8_lossy(&bytes[..cut]);
        return Ok(Value::int(
            i64::try_from(decoded.chars().count()).unwrap_or(i64::MAX),
        ));
    }
    let as_utf8 = call_method(interp, text, "encode", &[Value::string("utf-8")])?;
    let head = slice(interp, &as_utf8, Value::none(), offset.clone())?;
    let decode = interp.get_attr(&head, "decode")?;
    let decoded = call_kw(
        interp,
        decode,
        &[Value::string("utf-8")],
        &[("errors", Value::string("replace"))],
    )?;
    Ok(Value::int(len(interp, &decoded)?))
}

pub(super) fn byte_offset_to_character_offset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&BYTE_OFFSET_TO_CHARACTER_OFFSET, args)?;
    let text = bound.or_none(0);
    let offset = bound.or_none(1);
    byte_offset_to_char_offset(interp, &text, &offset)
}

/// `_display_width(line, offset)`: the width of `line[:offset]` on a fixed
/// width output device (East Asian wide and fullwidth characters take two
/// columns).
fn display_width_of(interp: &mut Interpreter, line: &Value, offset: &Value) -> Result<Value> {
    // Fast track for ASCII-only strings
    let ascii = match line.as_str() {
        Some(s) => s.is_ascii(),
        None => {
            let flag = call_method(interp, line, "isascii", &[])?;
            truthy(interp, &flag)?
        }
    };
    if ascii {
        return Ok(offset.clone());
    }
    if let (Some(s), Some(off)) = (line.as_str().and_then(plain), small_int(offset)) {
        let chars: Vec<char> = s.chars().collect();
        let n = i64::try_from(chars.len()).unwrap_or(i64::MAX);
        let cut = if off < 0 {
            (n + off).max(0)
        } else {
            off.min(n)
        };
        let cut = usize::try_from(cut).unwrap_or(0);
        let width: i64 = chars[..cut]
            .iter()
            .map(|&c| {
                let eaw = crate::builtin_modules::unicodedata::east_asian_width_of(c as u32);
                if WIDE_CHAR_SPECIFIERS.contains(eaw) {
                    2
                } else {
                    1
                }
            })
            .sum();
        return Ok(Value::int(width));
    }
    let unicodedata = interp.load_module("unicodedata")?;
    let east_asian_width = interp.get_attr(&unicodedata, "east_asian_width")?;
    let head = slice(interp, line, Value::none(), offset.clone())?;
    let chars = PyIter::new(interp, &head)?;
    let mut width = Value::int(0);
    while let Some(c) = chars.next(interp)? {
        let eaw = call(interp, east_asian_width.clone(), &[c])?;
        let wide = compare(
            interp,
            &eaw,
            BinaryOp::In,
            &Value::string(WIDE_CHAR_SPECIFIERS),
        )?;
        width = binop(
            interp,
            &width,
            BinaryOp::Add,
            &Value::int(if wide { 2 } else { 1 }),
        )?;
    }
    Ok(width)
}

pub(super) fn display_width(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&DISPLAY_WIDTH, args)?;
    let line = bound.or_none(0);
    let offset = bound.or_none(1);
    display_width_of(interp, &line, &offset)
}

/// `segment[i]` of a character vector, as a Python index.
fn char_at(chars: &[char], i: i64) -> Option<char> {
    usize::try_from(i).ok().and_then(|i| chars.get(i).copied())
}

/// `segment[lo:hi]` of a character vector, for non-negative bounds.
fn char_slice(chars: &[char], lo: i64, hi: i64) -> Vec<char> {
    let n = chars.len();
    let lo = usize::try_from(lo.max(0)).unwrap_or(0).min(n);
    let hi = usize::try_from(hi.max(0)).unwrap_or(0).min(n).max(lo);
    chars[lo..hi].to_vec()
}

/// An `int` attribute of an `ast` node.
fn node_int(interp: &mut Interpreter, node: &Value, path: &[&str]) -> Result<Value> {
    let mut value = node.clone();
    for name in path {
        value = interp.get_attr(&value, name)?;
    }
    Ok(value)
}

fn expect_int(value: &Value) -> Result<i64> {
    small_int(value).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "'{}' object cannot be interpreted as an integer",
                super::support::type_name(value)
            ),
        )
    })
}

/// `_extract_caret_anchors_from_line_segment(segment)`.
fn extract_caret_anchors(interp: &mut Interpreter, segment: &Value) -> Result<Value> {
    let ast = interp.load_module("ast")?;
    let parse = interp.get_attr(&ast, "parse")?;
    let parsed = try_except(interp, "SyntaxError", |interp| {
        call(interp, parse, std::slice::from_ref(segment))
    })?;
    let Ok(tree) = parsed else {
        return Ok(Value::none());
    };
    let body = interp.get_attr(&tree, "body")?;
    if len(interp, &body)? != 1 {
        return Ok(Value::none());
    }
    let statement = getitem(interp, &body, Value::int(0))?;
    let expr_class = interp.get_attr(&ast, "Expr")?;
    if !isinstance(interp, &statement, &expr_class)? {
        return Ok(Value::none());
    }
    let Some(expr) = getattr_opt(interp, &statement, "value")? else {
        return Ok(Value::none());
    };
    let Some(text) = segment.as_str().and_then(plain) else {
        return Ok(Value::none());
    };
    let chars: Vec<char> = text.chars().collect();
    let seg_len = i64::try_from(chars.len()).unwrap_or(i64::MAX);
    let binop_class = interp.get_attr(&ast, "BinOp")?;
    let subscript_class = interp.get_attr(&ast, "Subscript")?;
    if isinstance(interp, &expr, &binop_class)? {
        let left_end = node_int(interp, &expr, &["left", "end_col_offset"])?;
        let right_start = node_int(interp, &expr, &["right", "col_offset"])?;
        let operator_start = expect_int(&byte_offset_to_char_offset(interp, segment, &left_end)?)?;
        let operator_end = expect_int(&byte_offset_to_char_offset(interp, segment, &right_start)?)?;
        let operator_str = char_slice(&chars, operator_start, operator_end);
        let lstripped = operator_str.iter().take_while(|&&c| is_py_space(c)).count();
        let operator_offset = i64::try_from(lstripped).unwrap_or(0);
        let mut left_anchor = expect_int(&left_end)? + operator_offset;
        let mut right_anchor = left_anchor + 1;
        let operator_len = i64::try_from(operator_str.len()).unwrap_or(0);
        if operator_offset + 1 < operator_len
            && char_at(&operator_str, operator_offset + 1).is_some_and(|c| !is_py_space(c))
        {
            right_anchor += 1;
        }
        while left_anchor < seg_len
            && char_at(&chars, left_anchor).is_some_and(|ch| is_py_space(ch) || ")#".contains(ch))
        {
            left_anchor += 1;
            right_anchor += 1;
        }
        let left = byte_offset_to_char_offset(interp, segment, &Value::int(left_anchor))?;
        let right = byte_offset_to_char_offset(interp, segment, &Value::int(right_anchor))?;
        let anchors = global("_Anchors")?;
        return call(interp, anchors, &[left, right]);
    }
    if isinstance(interp, &expr, &subscript_class)? {
        let value_end = node_int(interp, &expr, &["value", "end_col_offset"])?;
        let slice_end = node_int(interp, &expr, &["slice", "end_col_offset"])?;
        let slice_end = binop(interp, &slice_end, BinaryOp::Add, &Value::int(1))?;
        let mut left_anchor =
            expect_int(&byte_offset_to_char_offset(interp, segment, &value_end)?)?;
        let mut right_anchor =
            expect_int(&byte_offset_to_char_offset(interp, segment, &slice_end)?)?;
        while left_anchor < seg_len
            && char_at(&chars, left_anchor).is_some_and(|ch| is_py_space(ch) || ch != '[')
        {
            left_anchor += 1;
        }
        while right_anchor < seg_len
            && char_at(&chars, right_anchor).is_some_and(|ch| is_py_space(ch) || ch != ']')
        {
            right_anchor += 1;
        }
        if right_anchor < seg_len {
            right_anchor += 1;
        }
        let anchors = global("_Anchors")?;
        return call(
            interp,
            anchors,
            &[Value::int(left_anchor), Value::int(right_anchor)],
        );
    }
    Ok(Value::none())
}

pub(super) fn extract_caret_anchors_from_line_segment(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&EXTRACT_CARET_ANCHORS, args)?;
    let segment = bound.or_none(0);
    extract_caret_anchors(interp, &segment)
}

/// `StackSummary.format_frame_summary(self, frame_summary)`.
pub(super) fn format_frame_summary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&SS_FORMAT_FRAME_SUMMARY, args)?;
    let fs = bound.or_none(1);
    let mut row: Vec<Value> = Vec::new();
    let filename = interp.get_attr(&fs, "filename")?;
    let lineno = interp.get_attr(&fs, "lineno")?;
    let name = interp.get_attr(&fs, "name")?;
    let filename = format_field(interp, &filename)?;
    let lineno = format_field(interp, &lineno)?;
    let name = format_field(interp, &name)?;
    row.push(Value::string(format!(
        "  File \"{filename}\", line {lineno}, in {name}\n"
    )));
    let line_value = interp.get_attr(&fs, "line")?;
    if truthy(interp, &line_value)? {
        let line_value = interp.get_attr(&fs, "line")?;
        let stripped_line = strip(interp, &line_value, Strip::Both)?;
        let shown = format_field(interp, &stripped_line)?;
        row.push(Value::string(format!("    {shown}\n")));
        format_carets(interp, &fs, &stripped_line, &mut row)?;
    }
    let locals = interp.get_attr(&fs, "locals")?;
    if truthy(interp, &locals)? {
        let locals = interp.get_attr(&fs, "locals")?;
        let items = call_method(interp, &locals, "items", &[])?;
        let sorted = call_builtin(interp, "sorted", &[items])?;
        let entries = PyIter::new(interp, &sorted)?;
        while let Some(entry) = entries.next(interp)? {
            let pair = unpack(interp, &entry, 2)?;
            let name = format_field(interp, &pair[0])?;
            let value = format_field(interp, &pair[1])?;
            row.push(Value::string(format!("    {name} = {value}\n")));
        }
    }
    join(interp, "", row)
}

/// The PEP 657 indicator line of `format_frame_summary`.
fn format_carets(
    interp: &mut Interpreter,
    fs: &Value,
    stripped_line: &Value,
    row: &mut Vec<Value>,
) -> Result<()> {
    if interp.cold.runtime_config.no_debug_ranges {
        return Ok(());
    }
    let line = interp.get_attr(fs, "_original_line")?;
    let orig_line_len = len(interp, &line)?;
    let current = interp.get_attr(fs, "line")?;
    let lstripped = strip(interp, &current, Strip::Left)?;
    let frame_line_len = len(interp, &lstripped)?;
    let stripped_characters = Value::int(orig_line_len - frame_line_len);
    let colno = interp.get_attr(fs, "colno")?;
    if colno.is_none() {
        return Ok(());
    }
    let end_colno = interp.get_attr(fs, "end_colno")?;
    if end_colno.is_none() {
        return Ok(());
    }
    let colno = interp.get_attr(fs, "colno")?;
    let start_offset = byte_offset_to_char_offset(interp, &line, &colno)?;
    let end_colno = interp.get_attr(fs, "end_colno")?;
    let mut end_offset = byte_offset_to_char_offset(interp, &line, &end_colno)?;
    let code_segment = slice(interp, &line, start_offset.clone(), end_offset.clone())?;

    let mut anchors = Value::none();
    let lineno = interp.get_attr(fs, "lineno")?;
    let end_lineno = interp.get_attr(fs, "end_lineno")?;
    if compare(interp, &lineno, BinaryOp::Eq, &end_lineno)? {
        // with suppress(Exception):
        if let Ok(found) = try_except(interp, "Exception", |interp| {
            extract_caret_anchors(interp, &code_segment)
        })? {
            anchors = found;
        }
    } else {
        // Don't count the newline since the anchors only need to go up until
        // the last character of the line.
        let rstripped = strip(interp, &line, Strip::Right)?;
        end_offset = Value::int(len(interp, &rstripped)?);
    }

    // show indicators if primary char doesn't span the frame line
    let span = binop(interp, &end_offset, BinaryOp::Sub, &start_offset)?;
    let stripped_len = Value::int(len(interp, stripped_line)?);
    let mut show = compare(interp, &span, BinaryOp::Lt, &stripped_len)?;
    let has_anchors = truthy(interp, &anchors)?;
    if !show && has_anchors {
        let right = interp.get_attr(&anchors, "right_start_offset")?;
        let left = interp.get_attr(&anchors, "left_end_offset")?;
        let width = binop(interp, &right, BinaryOp::Sub, &left)?;
        show = compare(interp, &width, BinaryOp::Gt, &Value::int(0))?;
    }
    if !show {
        return Ok(());
    }
    // When showing this on a terminal, some of the non-ASCII characters
    // might be rendered as double-width characters, so we need to take that
    // into account when calculating the length of the line.
    let one = Value::int(1);
    let dp_start = display_width_of(interp, &line, &start_offset)?;
    let dp_start_offset = binop(interp, &dp_start, BinaryOp::Add, &one)?;
    let dp_end = display_width_of(interp, &line, &end_offset)?;
    let dp_end_offset = binop(interp, &dp_end, BinaryOp::Add, &one)?;

    row.push(Value::string("    "));
    let pad = binop(
        interp,
        &dp_start_offset,
        BinaryOp::Sub,
        &stripped_characters,
    )?;
    row.push(binop(interp, &Value::string(" "), BinaryOp::Mul, &pad)?);

    if has_anchors {
        let left = interp.get_attr(&anchors, "left_end_offset")?;
        let dp_left_end_offset = display_width_of(interp, &code_segment, &left)?;
        let right = interp.get_attr(&anchors, "right_start_offset")?;
        let dp_right_start_offset = display_width_of(interp, &code_segment, &right)?;
        let primary = interp.get_attr(&anchors, "primary_char")?;
        row.push(binop(interp, &primary, BinaryOp::Mul, &dp_left_end_offset)?);
        let secondary = interp.get_attr(&anchors, "secondary_char")?;
        let middle = binop(
            interp,
            &dp_right_start_offset,
            BinaryOp::Sub,
            &dp_left_end_offset,
        )?;
        row.push(binop(interp, &secondary, BinaryOp::Mul, &middle)?);
        let primary = interp.get_attr(&anchors, "primary_char")?;
        let tail = binop(interp, &dp_end_offset, BinaryOp::Sub, &dp_start_offset)?;
        let tail = binop(interp, &tail, BinaryOp::Sub, &dp_right_start_offset)?;
        row.push(binop(interp, &primary, BinaryOp::Mul, &tail)?);
    } else {
        let width = binop(interp, &dp_end_offset, BinaryOp::Sub, &dp_start_offset)?;
        row.push(binop(interp, &Value::string("^"), BinaryOp::Mul, &width)?);
    }
    row.push(Value::string("\n"));
    Ok(())
}

/// `StackSummary.format(self)`: one string per frame, with runs of more
/// than `_RECURSIVE_CUTOFF` identical frames folded into a
/// `[Previous line repeated N more times]` line.
pub(super) fn format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&SS_FORMAT, args)?;
    let this = bound.or_none(0);
    let mut result = Vec::new();
    let mut last_file = Value::none();
    let mut last_line = Value::none();
    let mut last_name = Value::none();
    let mut count: i64 = 0;
    let frames = PyIter::new(interp, &this)?;
    while let Some(fs) = frames.next(interp)? {
        let formatted = call_method(
            interp,
            &this,
            "format_frame_summary",
            std::slice::from_ref(&fs),
        )?;
        if formatted.is_none() {
            continue;
        }
        if differs(interp, &fs, &last_file, &last_line, &last_name)? {
            if count > RECURSIVE_CUTOFF {
                result.push(repeated_line(count - RECURSIVE_CUTOFF));
            }
            last_file = interp.get_attr(&fs, "filename")?;
            last_line = interp.get_attr(&fs, "lineno")?;
            last_name = interp.get_attr(&fs, "name")?;
            count = 0;
        }
        count += 1;
        if count > RECURSIVE_CUTOFF {
            continue;
        }
        result.push(formatted);
    }
    if count > RECURSIVE_CUTOFF {
        result.push(repeated_line(count - RECURSIVE_CUTOFF));
    }
    Ok(Value::list(result))
}

/// `last_file is None or last_file != frame_summary.filename or ...`.
fn differs(
    interp: &mut Interpreter,
    fs: &Value,
    last_file: &Value,
    last_line: &Value,
    last_name: &Value,
) -> Result<bool> {
    for (last, field) in [
        (last_file, "filename"),
        (last_line, "lineno"),
        (last_name, "name"),
    ] {
        if last.is_none() {
            return Ok(true);
        }
        let current = interp.get_attr(fs, field)?;
        if compare(interp, last, BinaryOp::Ne, &current)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn repeated_line(count: i64) -> Value {
    let plural = if count > 1 { "s" } else { "" };
    Value::string(format!(
        "  [Previous line repeated {count} more time{plural}]\n"
    ))
}
