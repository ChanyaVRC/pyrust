//! `_mdiff` and `HtmlDiff`.
//!
//! `_mdiff` is the source's three nested generators (`_line_iterator`,
//! `_line_pair_iterator` and the context filter) as one lazy state machine
//! pulling from `ndiff`.  `HtmlDiff` keeps the source's data flow: every
//! step is a method looked up on `self` (`_make_prefix`,
//! `_tab_newline_replace`, `_line_wrapper`, `_split_line`, `_collect_lines`,
//! `_format_line`, `_convert_flags`, `make_table`) and the templates are
//! attributes, so subclasses customising any of them work as in CPython.

use std::collections::VecDeque;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, Value, ValueKind};

use super::args::{self, bind};
use super::differ::{ndiff_lines, stock_character_junk};
use super::dispatch::{NativeId, is_stock_mdiff, resolve};
use super::support::{
    GenBody, PyIter, arith, call, call_kw, call_method, collect, compare, frame, generator, global,
    index_i64, item_at, len_of, percent, small_int, str_of, str_text, truthy, try_swallow, unpack,
};

// --- _mdiff ------------------------------------------------------------------------------------

/// `(from, to, flag)` of `_mdiff`.
type Row = (Value, Value, Value);

fn row_value((from, to, flag): Row) -> Value {
    Value::tuple(vec![from, to, flag])
}

/// The text of an `ndiff` line.
fn line_text(interp: &mut Interpreter, line: &Value) -> Result<String> {
    if let Some(text) = str_of(line) {
        return Ok(text);
    }
    crate::builtin_modules::operator::getitem_value(interp, line.clone(), Value::int(0))?;
    Err(super::support::type_error(format!(
        "_mdiff: expected str lines, not {}",
        super::support::type_name(line)
    )))
}

/// `text[n:]` by code points.
fn skip_chars(text: &str, n: usize) -> &str {
    let cut = text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    &text[cut..]
}

/// The runs of `+`, `-` or `^` in `markers` (`change_re.sub` matches).
fn change_runs(markers: &[char]) -> Vec<(char, usize, usize)> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < markers.len() {
        let c = markers[i];
        if matches!(c, '+' | '-' | '^') {
            let start = i;
            while i < markers.len() && markers[i] == c {
                i += 1;
            }
            runs.push((c, start, i));
        } else {
            i += 1;
        }
    }
    runs
}

/// `_line_iterator`.
struct LineIter {
    diff: PyIter,
    lines: VecDeque<Value>,
    num_blanks_pending: i64,
    num_blanks_to_yield: i64,
    /// `_make_line`'s `num_lines` default.
    num_lines: [i64; 2],
    out: VecDeque<Row>,
    done: bool,
}

/// `_make_line`'s `format_key`.
#[derive(Clone, Copy)]
enum Key {
    Plain,
    Intraline,
    Add,
    Sub,
}

impl LineIter {
    /// `_make_line(lines, format_key, side)`; `copy` makes it work on
    /// `lines[:]`.
    fn make_line(
        &mut self,
        interp: &mut Interpreter,
        key: Key,
        side: usize,
        copy: bool,
    ) -> Result<Value> {
        self.num_lines[side] += 1;
        let num = Value::int(self.num_lines[side]);
        let pop = |this: &mut Self, at: usize| -> Value {
            if copy {
                this.lines.get(at).cloned().unwrap_or_else(Value::none)
            } else {
                this.lines.pop_front().unwrap_or_else(Value::none)
            }
        };
        let text = match key {
            Key::Plain => {
                let line = pop(self, 0);
                let text = line_text(interp, &line)?;
                skip_chars(&text, 2).to_string()
            }
            Key::Intraline => {
                let text = pop(self, 0);
                let markers = pop(self, 1);
                let mut text: Vec<char> = line_text(interp, &text)?.chars().collect();
                let markers: Vec<char> = line_text(interp, &markers)?.chars().collect();
                for (key, begin, end) in change_runs(&markers).into_iter().rev() {
                    let len = text.len();
                    let (b, e) = (begin.min(len), end.min(len).max(begin.min(len)));
                    let mut next = Vec::with_capacity(len + 3);
                    next.extend_from_slice(&text[..b]);
                    next.push('\0');
                    next.push(key);
                    next.extend_from_slice(&text[b..e]);
                    next.push('\x01');
                    next.extend_from_slice(&text[e.max(b)..]);
                    text = next;
                }
                text.into_iter().skip(2).collect()
            }
            Key::Add | Key::Sub => {
                let line = pop(self, 0);
                let text = line_text(interp, &line)?;
                let mut text = skip_chars(&text, 2).to_string();
                if text.is_empty() {
                    text = " ".to_string();
                }
                let mark = if matches!(key, Key::Add) { '+' } else { '-' };
                format!("\0{mark}{text}\x01")
            }
        };
        Ok(Value::tuple(vec![num, Value::string(text)]))
    }

    fn push(&mut self, from: Value, to: Value, flag: bool) {
        self.out.push_back((from, to, Value::bool_(flag)));
    }

    /// One pass of the `while True` loop; `true` when it returned.
    fn body(&mut self, interp: &mut Interpreter) -> Result<bool> {
        while self.lines.len() < 4 {
            let line = self
                .diff
                .next(interp)?
                .unwrap_or_else(|| Value::string("X"));
            self.lines.push_back(line);
        }
        let mut s = String::new();
        for line in self.lines.clone() {
            let text = line_text(interp, &line)?;
            match text.chars().next() {
                Some(c) => s.push(c),
                None => {
                    return Err(PyError::named(
                        "IndexError",
                        "string index out of range".to_string(),
                    ));
                }
            }
        }
        let none = Value::none;
        let blank = || Value::tuple(vec![Value::string(""), Value::string("\n")]);
        let (from_line, to_line);
        if s.starts_with('X') {
            // When no more lines, pump out any remaining blank lines.
            self.num_blanks_to_yield = self.num_blanks_pending;
            (from_line, to_line) = (none(), none());
        } else if s.starts_with("-?+?") {
            // Simple intraline change.
            let from = self.make_line(interp, Key::Intraline, 0, false)?;
            let to = self.make_line(interp, Key::Intraline, 1, false)?;
            self.push(from, to, true);
            return Ok(false);
        } else if s.starts_with("--++") {
            // In delete block, add block coming.
            self.num_blanks_pending -= 1;
            let from = self.make_line(interp, Key::Sub, 0, false)?;
            self.push(from, none(), true);
            return Ok(false);
        } else if s.starts_with("--?+") || s.starts_with("--+") || s.starts_with("- ") {
            // In delete block and see an intraline change or unchanged line
            // coming: yield the delete line and then blanks.
            from_line = self.make_line(interp, Key::Sub, 0, false)?;
            to_line = none();
            (self.num_blanks_to_yield, self.num_blanks_pending) = (self.num_blanks_pending - 1, 0);
        } else if s.starts_with("-+?") {
            let from = self.make_line(interp, Key::Plain, 0, false)?;
            let to = self.make_line(interp, Key::Intraline, 1, false)?;
            self.push(from, to, true);
            return Ok(false);
        } else if s.starts_with("-?+") {
            let from = self.make_line(interp, Key::Intraline, 0, false)?;
            let to = self.make_line(interp, Key::Plain, 1, false)?;
            self.push(from, to, true);
            return Ok(false);
        } else if s.starts_with('-') {
            // Delete FROM line.
            self.num_blanks_pending -= 1;
            let from = self.make_line(interp, Key::Sub, 0, false)?;
            self.push(from, none(), true);
            return Ok(false);
        } else if s.starts_with("+--") {
            // In add block, delete block coming.
            self.num_blanks_pending += 1;
            let to = self.make_line(interp, Key::Add, 1, false)?;
            self.push(none(), to, true);
            return Ok(false);
        } else if s.starts_with("+ ") || s.starts_with("+-") {
            // Will be leaving an add block: yield blanks then add line.
            from_line = none();
            to_line = self.make_line(interp, Key::Add, 1, false)?;
            (self.num_blanks_to_yield, self.num_blanks_pending) = (self.num_blanks_pending + 1, 0);
        } else if s.starts_with('+') {
            // Inside an add block, yield the add line.
            self.num_blanks_pending += 1;
            let to = self.make_line(interp, Key::Add, 1, false)?;
            self.push(none(), to, true);
            return Ok(false);
        } else if s.starts_with(' ') {
            // Unchanged text, yield it to both sides.
            let from = self.make_line(interp, Key::Plain, 0, true)?;
            let to = self.make_line(interp, Key::Plain, 1, false)?;
            self.push(from, to, false);
            return Ok(false);
        } else {
            (from_line, to_line) = (none(), none());
        }
        // Catch up on the blank lines so the next from/to pair is lined up.
        while self.num_blanks_to_yield < 0 {
            self.num_blanks_to_yield += 1;
            self.push(none(), blank(), true);
        }
        while self.num_blanks_to_yield > 0 {
            self.num_blanks_to_yield -= 1;
            self.push(blank(), none(), true);
        }
        if s.starts_with('X') {
            return Ok(true);
        }
        self.push(from_line, to_line, true);
        Ok(false)
    }

    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<Row>> {
        loop {
            if let Some(row) = self.out.pop_front() {
                return Ok(Some(row));
            }
            if self.done {
                return Ok(None);
            }
            if self.body(interp)? {
                self.done = true;
            }
        }
    }
}

/// `_line_pair_iterator`.
struct LinePairs {
    lines: LineIter,
    fromlines: VecDeque<(Value, Value)>,
    tolines: VecDeque<(Value, Value)>,
}

impl LinePairs {
    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<Row>> {
        while self.fromlines.is_empty() || self.tolines.is_empty() {
            let Some((from, to, found)) = self.lines.next(interp)? else {
                return Ok(None);
            };
            if !from.is_none() {
                self.fromlines.push_back((from, found.clone()));
            }
            if !to.is_none() {
                self.tolines.push_back((to, found));
            }
        }
        let (from, from_diff) = self
            .fromlines
            .pop_front()
            .unwrap_or_else(|| (Value::none(), Value::none()));
        let (to, to_diff) = self
            .tolines
            .pop_front()
            .unwrap_or_else(|| (Value::none(), Value::none()));
        let flag = if truthy(interp, &from_diff)? {
            from_diff
        } else {
            to_diff
        };
        Ok(Some((from, to, flag)))
    }
}

/// Where the context filter is.
enum Ctx {
    /// Collecting lines until a difference shows up.
    Collect {
        index: usize,
        buffer: Vec<Option<Value>>,
    },
    /// Yielding the collected lines.
    Flush {
        index: usize,
        remaining: usize,
        buffer: Vec<Option<Value>>,
    },
    /// Yielding the context lines after a change.
    After { lines_to_write: usize },
}

struct MDiff {
    start: Option<[Value; 5]>,
    pairs: Option<LinePairs>,
    /// `context + 1` and the filter state, `None` without context.
    context: Option<(usize, Ctx)>,
    done: bool,
}

impl MDiff {
    fn begin(&mut self, interp: &mut Interpreter, start: [Value; 5]) -> Result<()> {
        let [fromlines, tolines, context, linejunk, charjunk] = start;
        let diff = ndiff_lines(interp, fromlines, tolines, linejunk, charjunk)?;
        let diff = PyIter::new(interp, &diff)?;
        self.pairs = Some(LinePairs {
            lines: LineIter {
                diff,
                lines: VecDeque::new(),
                num_blanks_pending: 0,
                num_blanks_to_yield: 0,
                num_lines: [0, 0],
                out: VecDeque::new(),
                done: false,
            },
            fromlines: VecDeque::new(),
            tolines: VecDeque::new(),
        });
        if !context.is_none() {
            let context = arith(interp, &context, BinaryOp::Add, &Value::int(1))?;
            let size = match small_int(&context) {
                Some(n) => n,
                None => {
                    // `[None] * context` raises for a non-integer.
                    interp.eval_binary(
                        Value::list(vec![Value::none()]),
                        BinaryOp::Mul,
                        context.clone(),
                    )?;
                    index_i64(interp, &context)?
                }
            };
            if size == 0 {
                self.context = Some((
                    0,
                    Ctx::Collect {
                        index: 0,
                        buffer: Vec::new(),
                    },
                ));
            } else if size < 0 {
                self.context = Some((
                    usize::MAX,
                    Ctx::Collect {
                        index: 0,
                        buffer: Vec::new(),
                    },
                ));
            } else {
                let size = usize::try_from(size).unwrap_or(usize::MAX);
                self.context = Some((
                    size,
                    Ctx::Collect {
                        index: 0,
                        buffer: vec![None; size],
                    },
                ));
            }
        }
        Ok(())
    }

    fn next_pair(&mut self, interp: &mut Interpreter) -> Result<Option<Row>> {
        match self.pairs.as_mut() {
            Some(pairs) => pairs.next(interp),
            None => Ok(None),
        }
    }

    fn step_context(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            let Some((context, ctx)) = self.context.take() else {
                return Ok(None);
            };
            match ctx {
                Ctx::Collect {
                    mut index,
                    mut buffer,
                } => {
                    let Some(row) = self.next_pair(interp)? else {
                        return Ok(None);
                    };
                    if context == 0 {
                        return Err(PyError::named(
                            "ZeroDivisionError",
                            "integer modulo by zero".to_string(),
                        ));
                    }
                    if buffer.is_empty() {
                        return Err(PyError::named(
                            "IndexError",
                            "list assignment index out of range".to_string(),
                        ));
                    }
                    let found_false = matches!(row.2.kind(), ValueKind::Bool(false));
                    buffer[index % context] = Some(row_value(row));
                    index += 1;
                    if found_false {
                        self.context = Some((context, Ctx::Collect { index, buffer }));
                        continue;
                    }
                    // Yield the lines collected so far, the separator first.
                    let (start, remaining) = if index > context {
                        (index, context)
                    } else {
                        (0, index)
                    };
                    self.context = Some((
                        context,
                        Ctx::Flush {
                            index: start,
                            remaining,
                            buffer,
                        },
                    ));
                    if index > context {
                        return Ok(Some(row_value((
                            Value::none(),
                            Value::none(),
                            Value::none(),
                        ))));
                    }
                }
                Ctx::Flush {
                    index,
                    remaining,
                    buffer,
                } => {
                    if remaining == 0 {
                        self.context = Some((
                            context,
                            Ctx::After {
                                lines_to_write: context - 1,
                            },
                        ));
                        continue;
                    }
                    let row = buffer[index % context].clone().unwrap_or_else(Value::none);
                    self.context = Some((
                        context,
                        Ctx::Flush {
                            index: index + 1,
                            remaining: remaining - 1,
                            buffer,
                        },
                    ));
                    return Ok(Some(row));
                }
                Ctx::After { lines_to_write } => {
                    if lines_to_write == 0 {
                        self.context = Some((
                            context,
                            Ctx::Collect {
                                index: 0,
                                buffer: vec![None; context],
                            },
                        ));
                        continue;
                    }
                    let Some(row) = self.next_pair(interp)? else {
                        return Ok(None);
                    };
                    let lines_to_write = if truthy(interp, &row.2)? {
                        context - 1
                    } else {
                        lines_to_write - 1
                    };
                    self.context = Some((context, Ctx::After { lines_to_write }));
                    return Ok(Some(row_value(row)));
                }
            }
        }
    }
}

impl GenBody for MDiff {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.done {
            return Ok(None);
        }
        if let Some(start) = self.start.take() {
            let _frame = frame(interp)?;
            self.begin(interp, start)?;
        }
        let result = if self.context.is_some() {
            self.step_context(interp)
        } else {
            Ok(self.next_pair(interp)?.map(row_value))
        };
        if !matches!(result, Ok(Some(_))) {
            self.done = true;
        }
        result
    }
}

/// `_mdiff(fromlines, tolines, context=None, linejunk=None,
/// charjunk=IS_CHARACTER_JUNK)`.
pub(super) fn mdiff(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::MDIFF, args)?;
    Ok(mdiff_value([
        bound.or_none(0),
        bound.or_none(1),
        bound.or_none(2),
        bound.or_none(3),
        bound.or(4, stock_character_junk),
    ]))
}

fn mdiff_value(args: [Value; 5]) -> Value {
    generator(MDiff {
        start: Some(args),
        pairs: None,
        context: None,
        done: false,
    })
}

// --- HtmlDiff ------------------------------------------------------------------------------------

fn attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    interp.get_attr(this, name)
}

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_INIT, args)?;
    let this = bound.or_none(0);
    let tabsize = bound.or(1, || Value::int(8));
    let wrapcolumn = bound.or_none(2);
    let linejunk = bound.or_none(3);
    let charjunk = bound.or(4, stock_character_junk);
    interp.assign_attr(this.clone(), "_tabsize", tabsize)?;
    interp.assign_attr(this.clone(), "_wrapcolumn", wrapcolumn)?;
    interp.assign_attr(this.clone(), "_linejunk", linejunk)?;
    interp.assign_attr(this, "_charjunk", charjunk)?;
    Ok(Value::none())
}

/// `make_file(...)`.
pub(super) fn make_file(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_MAKE_FILE, args)?;
    let this = bound.or_none(0);
    let fromlines = bound.or_none(1);
    let tolines = bound.or_none(2);
    let fromdesc = bound.or_empty(3);
    let todesc = bound.or_empty(4);
    let context = bound.or(5, || Value::bool_(false));
    let numlines = bound.or(6, || Value::int(5));
    let charset = bound.or(7, || Value::string("utf-8"));
    let _frame = frame(interp)?;

    let template = attr(interp, &this, "_file_template")?;
    let styles = attr(interp, &this, "_styles")?;
    let legend = attr(interp, &this, "_legend")?;
    let table = make_table_call(
        interp, &this, fromlines, tolines, fromdesc, todesc, context, numlines,
    )?;
    let mut dict = PyDict::default();
    dict.insert(PyKey::str_from("styles"), styles);
    dict.insert(PyKey::str_from("legend"), legend);
    dict.insert(PyKey::str_from("table"), table);
    dict.insert(PyKey::str_from("charset"), charset.clone());
    let text = interp.eval_binary(template, BinaryOp::Mod, Value::dict(dict))?;
    let encoded = call_method(
        interp,
        &text,
        "encode",
        &[charset.clone(), Value::string("xmlcharrefreplace")],
    )?;
    call_method(interp, &encoded, "decode", &[charset])
}

/// `self.make_table(fromlines, tolines, fromdesc, todesc, context=context,
/// numlines=numlines)`.
#[allow(clippy::too_many_arguments)]
fn make_table_call(
    interp: &mut Interpreter,
    this: &Value,
    fromlines: Value,
    tolines: Value,
    fromdesc: Value,
    todesc: Value,
    context: Value,
    numlines: Value,
) -> Result<Value> {
    match resolve(interp, this, NativeId::MakeTable)? {
        None => make_table_body(
            interp, this, fromlines, tolines, fromdesc, todesc, context, numlines,
        ),
        Some(callee) => call_kw(
            interp,
            callee,
            &[fromlines, tolines, fromdesc, todesc],
            &[("context", context), ("numlines", numlines)],
        ),
    }
}

/// `expand_tabs(line)` of `_tab_newline_replace`.
fn expand_tabs(interp: &mut Interpreter, this: &Value, line: &Value) -> Result<Value> {
    let tabsize = attr(interp, this, "_tabsize")?;
    if let (Some(text), Some(tabsize)) = (line.as_str(), small_int(&tabsize)) {
        let mut out = String::with_capacity(text.len());
        let mut col: i64 = 0;
        for ch in text.chars() {
            match ch {
                '\t' => {
                    if tabsize > 0 {
                        let incr = tabsize - col.rem_euclid(tabsize);
                        col += incr;
                        out.extend(std::iter::repeat_n('\t', incr as usize));
                    }
                }
                _ => {
                    col += 1;
                    out.push(if ch == '\0' { ' ' } else { ch });
                    if ch == '\n' || ch == '\r' {
                        col = 0;
                    }
                }
            }
        }
        return Ok(Value::string(out.trim_end_matches('\n')));
    }
    let s = |t: &str| Value::string(t);
    let line = call_method(interp, line, "replace", &[s(" "), s("\0")])?;
    let line = call_method(interp, &line, "expandtabs", &[tabsize])?;
    let line = call_method(interp, &line, "replace", &[s(" "), s("\t")])?;
    let line = call_method(interp, &line, "replace", &[s("\0"), s(" ")])?;
    call_method(interp, &line, "rstrip", &[s("\n")])
}

fn tab_newline_replace_body(
    interp: &mut Interpreter,
    this: &Value,
    fromlines: &Value,
    tolines: &Value,
) -> Result<Value> {
    let mut sides = Vec::with_capacity(2);
    for lines in [fromlines, tolines] {
        let mut out = Vec::new();
        let iter = PyIter::new(interp, lines)?;
        while let Some(line) = iter.next(interp)? {
            out.push(expand_tabs(interp, this, &line)?);
        }
        sides.push(Value::list(out));
    }
    Ok(Value::tuple(sides))
}

pub(super) fn tab_newline_replace(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::HTML_TAB_NEWLINE_REPLACE, args)?;
    let this = bound.or_none(0);
    let fromlines = bound.or_none(1);
    let tolines = bound.or_none(2);
    let _frame = frame(interp)?;
    tab_newline_replace_body(interp, &this, &fromlines, &tolines)
}

/// `data_list.append(item)`.
fn append(interp: &mut Interpreter, list: &Value, item: Value) -> Result<()> {
    if list.list_len().is_some() {
        return list.list_push(item);
    }
    call_method(interp, list, "append", &[item]).map(drop)
}

/// `_split_line(self, data_list, line_num, text)`; the source's recursion
/// through `self._split_line` is a loop while it stays native (each level
/// still enters a frame, as the recursion does).
fn split_line_body(
    interp: &mut Interpreter,
    this: &Value,
    data_list: &Value,
    line_num: Value,
    text: Value,
) -> Result<()> {
    let mut frames = Vec::new();
    let (mut line_num, mut text) = (line_num, text);
    loop {
        // If blank line or context separator, just add it to the output list.
        if !truthy(interp, &line_num)? {
            return append(interp, data_list, Value::tuple(vec![line_num, text]));
        }
        // If line text doesn't need wrapping, just add it to the output list.
        let size = len_of(interp, &text)?;
        let max = attr(interp, this, "_wrapcolumn")?;
        let Some(chars) = str_of(&text).map(|t| t.chars().collect::<Vec<char>>()) else {
            call_method(interp, &text, "count", &[Value::string("\0")])?;
            return Err(super::support::type_error(format!(
                "_split_line: expected str text, not {}",
                super::support::type_name(&text)
            )));
        };
        let markers = chars.iter().filter(|c| **c == '\0').count();
        let size_v = super::support::usize_value(size);
        let shown = Value::int(size as i64 - (markers * 3) as i64);
        if compare(interp, &size_v, BinaryOp::Le, &max)?
            || compare(interp, &shown, BinaryOp::Le, &max)?
        {
            return append(interp, data_list, Value::tuple(vec![line_num, text]));
        }
        // Scan text looking for the wrap point, keeping track if the wrap
        // point is inside markers.
        let mut i = 0usize;
        let mut n = 0i64;
        let mut mark: Option<char> = None;
        while compare(interp, &Value::int(n), BinaryOp::Lt, &max)? && i < size {
            if chars[i] == '\0' {
                i += 1;
                mark = Some(*chars.get(i).ok_or_else(|| {
                    PyError::named("IndexError", "string index out of range".to_string())
                })?);
                i += 1;
            } else if chars[i] == '\x01' {
                i += 1;
                mark = None;
            } else {
                i += 1;
                n += 1;
            }
        }
        // Wrap point is inside text, break it up into separate lines.
        let cut = i.min(chars.len());
        let mut line1: String = chars[..cut].iter().collect();
        let mut line2: String = chars[cut..].iter().collect();
        // If wrap point is inside markers, place end marker at end of first
        // line and start marker at beginning of second line.
        if let Some(mark) = mark {
            line1.push('\x01');
            line2 = format!("\0{mark}{line2}");
        }
        // Tack on first line onto the output list.
        append(
            interp,
            data_list,
            Value::tuple(vec![line_num, Value::string(line1)]),
        )?;
        // Use this routine again to wrap the remaining text.
        let next_num = Value::string(">");
        let next_text = Value::string(line2);
        match resolve(interp, this, NativeId::SplitLine)? {
            None => {
                frames.push(frame(interp)?);
                (line_num, text) = (next_num, next_text);
            }
            Some(callee) => {
                call(interp, callee, &[data_list.clone(), next_num, next_text])?;
                return Ok(());
            }
        }
    }
}

pub(super) fn split_line(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_SPLIT_LINE, args)?;
    let this = bound.or_none(0);
    let data_list = bound.or_none(1);
    let line_num = bound.or_none(2);
    let text = bound.or_none(3);
    let _frame = frame(interp)?;
    split_line_body(interp, &this, &data_list, line_num, text)?;
    Ok(Value::none())
}

/// `self._split_line(data_list, line_num, text)`.
fn split_line_call(
    interp: &mut Interpreter,
    this: &Value,
    data_list: &Value,
    line_num: Value,
    text: Value,
) -> Result<()> {
    match resolve(interp, this, NativeId::SplitLine)? {
        None => {
            let _frame = frame(interp)?;
            split_line_body(interp, this, data_list, line_num, text)
        }
        Some(callee) => call(interp, callee, &[data_list.clone(), line_num, text]).map(drop),
    }
}

/// `_line_wrapper(self, diffs)`.
struct LineWrapper {
    this: Value,
    diffs: Value,
    iter: Option<PyIter>,
    pending: VecDeque<Value>,
}

impl GenBody for LineWrapper {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.iter.is_none() {
            self.iter = Some(PyIter::new(interp, &self.diffs)?);
        }
        loop {
            if let Some(row) = self.pending.pop_front() {
                return Ok(Some(row));
            }
            let Some(iter) = self.iter.as_ref() else {
                return Ok(None);
            };
            let Some(item) = iter.next(interp)? else {
                return Ok(None);
            };
            let [fromdata, todata, flag] = unpack::<3>(interp, &item)?;
            // Check for context separators and pass them through.
            if flag.is_none() {
                return Ok(Some(Value::tuple(vec![fromdata, todata, flag])));
            }
            let [fromline, fromtext] = unpack::<2>(interp, &fromdata)?;
            let [toline, totext] = unpack::<2>(interp, &todata)?;
            // For each from/to line split it at the wrap column.
            let fromlist = Value::list(Vec::new());
            let tolist = Value::list(Vec::new());
            split_line_call(interp, &self.this, &fromlist, fromline, fromtext)?;
            split_line_call(interp, &self.this, &tolist, toline, totext)?;
            // Yield from/to line in pairs inserting blank lines as necessary.
            let mut froms: VecDeque<Value> = collect(interp, &fromlist)?.into();
            let mut tos: VecDeque<Value> = collect(interp, &tolist)?.into();
            let filler = || Value::tuple(vec![Value::string(""), Value::string(" ")]);
            while !froms.is_empty() || !tos.is_empty() {
                let fromdata = froms.pop_front().unwrap_or_else(filler);
                let todata = tos.pop_front().unwrap_or_else(filler);
                self.pending
                    .push_back(Value::tuple(vec![fromdata, todata, flag.clone()]));
            }
        }
    }
}

pub(super) fn line_wrapper(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_LINE_WRAPPER, args)?;
    let this = bound.or_none(0);
    let diffs = bound.or_none(1);
    Ok(generator(LineWrapper {
        this,
        diffs,
        iter: None,
        pending: VecDeque::new(),
    }))
}

/// `'%s' % value` text pieces of an HTML row.
fn piece(interp: &mut Interpreter, value: &Value) -> Result<String> {
    str_text(interp, value)
}

/// `'%d' % linenum` and `' id="%s%s"' % (self._prefix[side], linenum)`.
fn line_id(
    interp: &mut Interpreter,
    this: &Value,
    side: &Value,
    linenum: &Value,
) -> Result<(String, String)> {
    let num = match linenum.kind() {
        ValueKind::Int(n) => n.to_string(),
        ValueKind::Bool(b) => i64::from(b).to_string(),
        _ => {
            let text = percent(interp, "%d", linenum.clone())?;
            str_of(&text).unwrap_or_default()
        }
    };
    let prefixes = attr(interp, this, "_prefix")?;
    let prefix = item_at(interp, &prefixes, side)?;
    let prefix = piece(interp, &prefix)?;
    Ok((num.clone(), format!(" id=\"{prefix}{num}\"")))
}

/// `text.replace(old, new)`.
fn replace(interp: &mut Interpreter, text: Value, old: &str, new: &str) -> Result<Value> {
    if let Some(t) = text.as_str() {
        return Ok(Value::string(t.replace(old, new)));
    }
    call_method(
        interp,
        &text,
        "replace",
        &[Value::string(old), Value::string(new)],
    )
}

fn format_line_body(
    interp: &mut Interpreter,
    this: &Value,
    side: &Value,
    linenum: &Value,
    text: &Value,
) -> Result<Value> {
    let ids = try_swallow(
        || line_id(interp, this, side, linenum),
        |err| err.class_name_is("TypeError"),
    )?;
    let (num, id) = match ids {
        Ok((num, id)) => (num, id),
        Err(_) => (piece(interp, linenum)?, String::new()),
    };
    // Replace those things that would get confused with HTML symbols.
    let text = replace(interp, text.clone(), "&", "&amp;")?;
    let text = replace(interp, text, ">", "&gt;")?;
    let text = replace(interp, text, "<", "&lt;")?;
    // Make space non-breakable so they don't get compressed or line wrapped.
    let text = replace(interp, text, " ", "&nbsp;")?;
    let text = match text.as_str() {
        Some(t) => t
            .trim_end_matches(|c: char| pyrust_builtins::string::is_python_space_cp(c as u32))
            .to_string(),
        None => {
            let stripped = call_method(interp, &text, "rstrip", &[])?;
            piece(interp, &stripped)?
        }
    };
    Ok(Value::string(format!(
        "<td class=\"diff_header\"{id}>{num}</td><td nowrap=\"nowrap\">{text}</td>"
    )))
}

pub(super) fn format_line(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_FORMAT_LINE, args)?;
    let this = bound.or_none(0);
    let side = bound.or_none(1);
    let _flag = bound.or_none(2);
    let linenum = bound.or_none(3);
    let text = bound.or_none(4);
    let _frame = frame(interp)?;
    format_line_body(interp, &this, &side, &linenum, &text)
}

/// `self._format_line(side, flag, *data)`.
fn format_line_call(
    interp: &mut Interpreter,
    this: &Value,
    side: i64,
    flag: &Value,
    data: &Value,
) -> Result<Value> {
    let items = match super::support::tuple_items(data) {
        Some(items) => items,
        None => {
            if data.is_none() {
                return Err(super::support::type_error(format!(
                    "HtmlDiff._format_line() argument after * must be an iterable, not {}",
                    super::support::type_name(data)
                )));
            }
            collect(interp, data)?
        }
    };
    match resolve(interp, this, NativeId::FormatLine)? {
        None => {
            let [linenum, text] = <[Value; 2]>::try_from(items).map_err(|items| {
                super::support::type_error(format!(
                    "HtmlDiff._format_line() takes 5 positional arguments but {} were given",
                    items.len() + 3
                ))
            })?;
            let _frame = frame(interp)?;
            format_line_body(interp, this, &Value::int(side), &linenum, &text)
        }
        Some(callee) => {
            let mut pos = vec![Value::int(side), flag.clone()];
            pos.extend(items);
            call(interp, callee, &pos)
        }
    }
}

fn collect_lines_body(interp: &mut Interpreter, this: &Value, diffs: &Value) -> Result<Value> {
    let (mut fromlist, mut tolist, mut flaglist) = (Vec::new(), Vec::new(), Vec::new());
    // Pull from/to data and flags from mdiff style iterator.
    let iter = PyIter::new(interp, diffs)?;
    while let Some(item) = iter.next(interp)? {
        let [fromdata, todata, flag] = unpack::<3>(interp, &item)?;
        let attempt = try_swallow(
            || {
                let from = format_line_call(interp, this, 0, &flag, &fromdata)?;
                fromlist.push(from);
                let to = format_line_call(interp, this, 1, &flag, &todata)?;
                tolist.push(to);
                Ok(())
            },
            |err| err.class_name_is("TypeError"),
        )?;
        if attempt.is_err() {
            // Exceptions occur for lines where context separators go.
            fromlist.push(Value::none());
            tolist.push(Value::none());
        }
        flaglist.push(flag);
    }
    Ok(Value::tuple(vec![
        Value::list(fromlist),
        Value::list(tolist),
        Value::list(flaglist),
    ]))
}

pub(super) fn collect_lines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_COLLECT_LINES, args)?;
    let this = bound.or_none(0);
    let diffs = bound.or_none(1);
    let _frame = frame(interp)?;
    collect_lines_body(interp, &this, &diffs)
}

fn make_prefix_body(interp: &mut Interpreter, this: &Value) -> Result<()> {
    // Generate a unique anchor prefix so multiple tables can exist on the
    // same HTML page without conflicts.
    let class = global(interp, "HtmlDiff")?;
    let current = attr(interp, &class, "_default_prefix")?;
    let fromprefix = percent(interp, "from%d_", current.clone())?;
    let current = attr(interp, &class, "_default_prefix")?;
    let toprefix = percent(interp, "to%d_", current)?;
    let current = attr(interp, &class, "_default_prefix")?;
    let bumped = arith(interp, &current, BinaryOp::Add, &Value::int(1))?;
    interp.assign_attr(class, "_default_prefix", bumped)?;
    // Store prefixes so line format method has access.
    interp.assign_attr(
        this.clone(),
        "_prefix",
        Value::list(vec![fromprefix, toprefix]),
    )
}

pub(super) fn make_prefix(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_MAKE_PREFIX, args)?;
    let this = bound.or_none(0);
    let _frame = frame(interp)?;
    make_prefix_body(interp, &this)?;
    Ok(Value::none())
}

/// `fmt % (toprefix, n)` with `%s` / `%d` conversions.
fn anchor(interp: &mut Interpreter, fmt: &str, toprefix: &Value, n: Option<i64>) -> Result<Value> {
    let mut args = vec![toprefix.clone()];
    if let Some(n) = n {
        args.push(Value::int(n));
    }
    if let (Some(prefix), 1) = (toprefix.as_str(), args.len()) {
        return Ok(Value::string(fmt.replacen("%s", prefix, 1)));
    }
    percent(interp, fmt, Value::tuple(args))
}

#[allow(clippy::too_many_arguments)]
fn convert_flags_body(
    interp: &mut Interpreter,
    this: &Value,
    fromlist: Value,
    tolist: Value,
    flaglist: Value,
    context: &Value,
    numlines: &Value,
) -> Result<Value> {
    // All anchor names will be generated using the unique "to" prefix.
    let prefixes = attr(interp, this, "_prefix")?;
    let toprefix = item_at(interp, &prefixes, &Value::int(1))?;
    // Process change flags, generating middle column of next anchors/links.
    let flags = collect(interp, &flaglist)?;
    let n = len_of(interp, &flaglist)?;
    let mut next_id = vec![Value::string(""); n];
    let mut next_href = vec![Value::string(""); n];
    let (mut num_chg, mut in_change) = (0i64, false);
    let mut last = 0usize;
    for (i, flag) in flags.iter().enumerate() {
        if truthy(interp, flag)? {
            if !in_change {
                in_change = true;
                last = i;
                // At the beginning of a change, drop an anchor a few lines
                // (the context lines) before the change for the previous link.
                let back = arith(
                    interp,
                    &super::support::usize_value(i),
                    BinaryOp::Sub,
                    numlines,
                )?;
                let at = super::support::max2(interp, &Value::int(0), &back)?;
                let Some(at) = small_int(&at) else {
                    return Err(super::support::type_error(format!(
                        "list indices must be integers or slices, not {}",
                        super::support::type_name(&at)
                    )));
                };
                let id = anchor(
                    interp,
                    " id=\"difflib_chg_%s_%d\"",
                    &toprefix,
                    Some(num_chg),
                )?;
                let slot = usize::try_from(at)
                    .ok()
                    .filter(|&at| at < next_id.len())
                    .ok_or_else(|| {
                        PyError::named(
                            "IndexError",
                            "list assignment index out of range".to_string(),
                        )
                    })?;
                next_id[slot] = id;
                // At the beginning of a change, drop a link to the next change.
                num_chg += 1;
                next_href[last] = anchor(
                    interp,
                    "<a href=\"#difflib_chg_%s_%d\">n</a>",
                    &toprefix,
                    Some(num_chg),
                )?;
            }
        } else {
            in_change = false;
        }
    }
    // Check for cases where there is no content to avoid exceptions.
    let (fromlist, tolist, flaglist) = if !truthy(interp, &flaglist)? {
        next_id = vec![Value::string("")];
        next_href = vec![Value::string("")];
        last = 0;
        let flaglist = Value::list(vec![Value::bool_(false)]);
        if truthy(interp, context)? {
            let fromlist = Value::list(vec![Value::string(
                "<td></td><td>&nbsp;No Differences Found&nbsp;</td>",
            )]);
            (fromlist.clone(), fromlist, flaglist)
        } else {
            let fromlist = Value::list(vec![Value::string(
                "<td></td><td>&nbsp;Empty File&nbsp;</td>",
            )]);
            (fromlist.clone(), fromlist, flaglist)
        }
    } else {
        (fromlist, tolist, flaglist)
    };
    // If not a change on first line, drop a link.
    let first = item_at(interp, &flaglist, &Value::int(0))?;
    if !truthy(interp, &first)? {
        next_href[0] = anchor(
            interp,
            "<a href=\"#difflib_chg_%s_0\">f</a>",
            &toprefix,
            None,
        )?;
    }
    // Redo the last link to link to the top.
    next_href[last] = anchor(
        interp,
        "<a href=\"#difflib_chg_%s_top\">t</a>",
        &toprefix,
        None,
    )?;
    Ok(Value::tuple(vec![
        fromlist,
        tolist,
        flaglist,
        Value::list(next_href),
        Value::list(next_id),
    ]))
}

pub(super) fn convert_flags(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_CONVERT_FLAGS, args)?;
    let this = bound.or_none(0);
    let fromlist = bound.or_none(1);
    let tolist = bound.or_none(2);
    let flaglist = bound.or_none(3);
    let context = bound.or_none(4);
    let numlines = bound.or_none(5);
    let _frame = frame(interp)?;
    convert_flags_body(
        interp, &this, fromlist, tolist, flaglist, &context, &numlines,
    )
}

/// `'<th colspan="2" class="diff_header">%s</th>' % desc`.
fn header_cell(interp: &mut Interpreter, desc: &Value) -> Result<String> {
    if let Some(text) = desc.as_str() {
        return Ok(format!(
            "<th colspan=\"2\" class=\"diff_header\">{text}</th>"
        ));
    }
    let cell = percent(
        interp,
        "<th colspan=\"2\" class=\"diff_header\">%s</th>",
        desc.clone(),
    )?;
    Ok(str_of(&cell).unwrap_or_default())
}

#[allow(clippy::too_many_arguments)]
fn make_table_body(
    interp: &mut Interpreter,
    this: &Value,
    fromlines: Value,
    tolines: Value,
    fromdesc: Value,
    todesc: Value,
    context: Value,
    numlines: Value,
) -> Result<Value> {
    // Make unique anchor prefixes so that multiple tables may exist on the
    // same page without conflict.
    match resolve(interp, this, NativeId::MakePrefix)? {
        None => make_prefix_body(interp, this)?,
        Some(callee) => drop(call(interp, callee, &[])?),
    }
    // Change tabs to spaces before it gets more difficult after we insert
    // markup.
    let replaced = match resolve(interp, this, NativeId::TabNewlineReplace)? {
        None => tab_newline_replace_body(interp, this, &fromlines, &tolines)?,
        Some(callee) => call(interp, callee, &[fromlines, tolines])?,
    };
    let [fromlines, tolines] = unpack::<2>(interp, &replaced)?;
    // Create diffs iterator which generates side by side from/to data.
    let context_lines = if truthy(interp, &context)? {
        numlines.clone()
    } else {
        Value::none()
    };
    let linejunk = attr(interp, this, "_linejunk")?;
    let charjunk = attr(interp, this, "_charjunk")?;
    let mdiff = global(interp, "_mdiff")?;
    let mut diffs = if is_stock_mdiff(&mdiff) {
        mdiff_value([fromlines, tolines, context_lines, linejunk, charjunk])
    } else {
        call_kw(
            interp,
            mdiff,
            &[fromlines, tolines, context_lines],
            &[("linejunk", linejunk), ("charjunk", charjunk)],
        )?
    };
    // Set up iterator to wrap lines that exceed desired width.
    let wrapcolumn = attr(interp, this, "_wrapcolumn")?;
    if truthy(interp, &wrapcolumn)? {
        diffs = match resolve(interp, this, NativeId::LineWrapper)? {
            None => generator(LineWrapper {
                this: this.clone(),
                diffs,
                iter: None,
                pending: VecDeque::new(),
            }),
            Some(callee) => call(interp, callee, &[diffs])?,
        };
    }
    // Collect up from/to lines and flags into lists (also format the lines).
    let collected = match resolve(interp, this, NativeId::CollectLines)? {
        None => collect_lines_body(interp, this, &diffs)?,
        Some(callee) => call(interp, callee, &[diffs])?,
    };
    let [fromlist, tolist, flaglist] = unpack::<3>(interp, &collected)?;
    // Process change flags, generating middle column of next anchors/links.
    let converted = match resolve(interp, this, NativeId::ConvertFlags)? {
        None => convert_flags_body(
            interp, this, fromlist, tolist, flaglist, &context, &numlines,
        )?,
        Some(callee) => call(
            interp,
            callee,
            &[
                fromlist,
                tolist,
                flaglist,
                context.clone(),
                numlines.clone(),
            ],
        )?,
    };
    let [fromlist, tolist, flaglist, next_href, next_id] = unpack::<5>(interp, &converted)?;

    let mut rows = String::new();
    let count = len_of(interp, &flaglist)?;
    for i in 0..count {
        let idx = Value::int(i as i64);
        let flag = item_at(interp, &flaglist, &idx)?;
        if flag.is_none() {
            // mdiff yields None on separator lines skip the bogus ones
            // generated for the first line.
            if i > 0 {
                rows.push_str("        </tbody>        \n        <tbody>\n");
            }
            continue;
        }
        let cells = [
            item_at(interp, &next_id, &idx)?,
            item_at(interp, &next_href, &idx)?,
            item_at(interp, &fromlist, &idx)?,
            item_at(interp, &next_href, &idx)?,
            item_at(interp, &tolist, &idx)?,
        ];
        let mut texts = Vec::with_capacity(5);
        for cell in &cells {
            texts.push(piece(interp, cell)?);
        }
        rows.push_str(&format!(
            "            <tr><td class=\"diff_next\"{}>{}</td>{}<td class=\"diff_next\">{}</td>{}</tr>\n",
            texts[0], texts[1], texts[2], texts[3], texts[4]
        ));
    }
    let header_row = if truthy(interp, &fromdesc)? || truthy(interp, &todesc)? {
        format!(
            "<thead><tr>{}{}{}{}</tr></thead>",
            "<th class=\"diff_next\"><br /></th>",
            header_cell(interp, &fromdesc)?,
            "<th class=\"diff_next\"><br /></th>",
            header_cell(interp, &todesc)?
        )
    } else {
        String::new()
    };
    let template = attr(interp, this, "_table_template")?;
    let prefixes = attr(interp, this, "_prefix")?;
    let prefix = item_at(interp, &prefixes, &Value::int(1))?;
    let mut dict = PyDict::default();
    dict.insert(PyKey::str_from("data_rows"), Value::string(rows));
    dict.insert(PyKey::str_from("header_row"), Value::string(header_row));
    dict.insert(PyKey::str_from("prefix"), prefix);
    let table = interp.eval_binary(template, BinaryOp::Mod, Value::dict(dict))?;
    let table = replace(interp, table, "\0+", "<span class=\"diff_add\">")?;
    let table = replace(interp, table, "\0-", "<span class=\"diff_sub\">")?;
    let table = replace(interp, table, "\0^", "<span class=\"diff_chg\">")?;
    let table = replace(interp, table, "\x01", "</span>")?;
    replace(interp, table, "\t", "&nbsp;")
}

pub(super) fn make_table(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::HTML_MAKE_TABLE, args)?;
    let this = bound.or_none(0);
    let fromlines = bound.or_none(1);
    let tolines = bound.or_none(2);
    let fromdesc = bound.or_empty(3);
    let todesc = bound.or_empty(4);
    let context = bound.or(5, || Value::bool_(false));
    let numlines = bound.or(6, || Value::int(5));
    let _frame = frame(interp)?;
    make_table_body(
        interp, &this, fromlines, tolines, fromdesc, todesc, context, numlines,
    )
}
