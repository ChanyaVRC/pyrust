//! `Differ`, `ndiff`, `restore`, `IS_LINE_JUNK`, `IS_CHARACTER_JUNK` and
//! `_keep_original_ws`.
//!
//! `Differ.compare` and its helpers are generators that delegate to each
//! other with `yield from` (`_fancy_replace` -> `_fancy_helper` ->
//! `_fancy_replace` ...).  [`Machine`] runs that nest as an explicit stack of
//! pending [`Task`]s, so the delta is produced lazily, line by line, in the
//! source's order: every `self._dump` / `self._fancy_replace` / ... is looked
//! up at the point the source calls it, a Python override's result is
//! iterated in place, and the `charjunk` / `linejunk` calls happen when the
//! source makes them.

use std::collections::VecDeque;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::dispatch::{NativeId, resolve};
use super::matcher::{Tag, is_line_junk_text};
use super::seqmatcher::{Cruncher, Opcodes};
use super::support::{
    GenBody, PyIter, builtin_exception, call, call_builtin, call_method, chain_exception, compare,
    equal, generator, global, index_i64, is_stock, item, percent, prefixed, small_int, str_of,
    str_text, truthy, type_error, type_name,
};

/// One pending piece of a delta.
enum Task {
    /// Precomputed lines.
    Lines(VecDeque<Value>),
    /// `yield from` the result of a Python-level call.
    Iter(PyIter),
    /// The native `_dump(tag, x, lo, hi)` at index `i`.
    Dump {
        tag: Value,
        x: Value,
        i: i64,
        hi: i64,
    },
    /// The native `_plain_replace(...)`, not started.
    PlainReplace(Range),
    /// The native `_fancy_replace(...)`, not started.
    FancyReplace(Range),
    /// `self._fancy_helper(...)`, looked up when started.
    FancyHelper(Range),
    /// The native `_fancy_helper(...)` body, not started.
    FancyHelperBody(Range),
    /// The synch pair of a `_fancy_replace`.
    Pair {
        cruncher: Box<Cruncher>,
        best_i: i64,
        best_j: i64,
        identical: bool,
    },
    /// The native `_qformat(aline, bline, atags, btags)`, not started.
    Qformat([Value; 4]),
}

/// `alo, ahi, blo, bhi`.
#[derive(Clone, Copy)]
struct Range {
    alo: i64,
    ahi: i64,
    blo: i64,
    bhi: i64,
}

/// `Differ.compare`'s own loop over the line-level opcodes.
struct CompareLoop {
    opcodes: Option<Opcodes>,
    next: usize,
}

/// A running `Differ` generator.
pub(super) struct Machine {
    this: Value,
    a: Value,
    b: Value,
    compare: Option<CompareLoop>,
    stack: Vec<Task>,
}

impl Machine {
    fn new(this: Value, a: Value, b: Value) -> Self {
        Self {
            this,
            a,
            b,
            compare: None,
            stack: Vec::new(),
        }
    }

    /// `self._dump(tag, x, lo, hi)`.
    fn dump(
        &self,
        interp: &mut Interpreter,
        tag: &str,
        side: Side,
        lo: i64,
        hi: i64,
    ) -> Result<Task> {
        let x = match side {
            Side::A => self.a.clone(),
            Side::B => self.b.clone(),
        };
        let tag = Value::string(tag);
        match resolve(interp, &self.this, NativeId::Dump)? {
            None => Ok(Task::Dump { tag, x, i: lo, hi }),
            Some(callee) => {
                let g = call(interp, callee, &[tag, x, Value::int(lo), Value::int(hi)])?;
                Ok(Task::Iter(PyIter::new(interp, &g)?))
            }
        }
    }

    fn range_args(&self, r: Range) -> [Value; 6] {
        [
            self.a.clone(),
            Value::int(r.alo),
            Value::int(r.ahi),
            self.b.clone(),
            Value::int(r.blo),
            Value::int(r.bhi),
        ]
    }

    /// `self.<_fancy_replace | _plain_replace>(a, alo, ahi, b, blo, bhi)`.
    fn replace_call(&self, interp: &mut Interpreter, id: NativeId, r: Range) -> Result<Task> {
        match resolve(interp, &self.this, id)? {
            None => Ok(match id {
                NativeId::PlainReplace => Task::PlainReplace(r),
                NativeId::FancyReplace => Task::FancyReplace(r),
                _ => Task::FancyHelperBody(r),
            }),
            Some(callee) => {
                let g = call(interp, callee, &self.range_args(r))?;
                Ok(Task::Iter(PyIter::new(interp, &g)?))
            }
        }
    }

    /// The next opcode of `compare` as tasks; `false` when there is none.
    fn next_opcode(&mut self, interp: &mut Interpreter) -> Result<bool> {
        let Some(state) = self.compare.as_mut() else {
            return Ok(false);
        };
        if state.opcodes.is_none() {
            let linejunk = interp.get_attr(&self.this, "linejunk")?;
            let mut cruncher = Cruncher::new(
                interp,
                Some(linejunk),
                Some(self.a.clone()),
                Some(self.b.clone()),
            )?;
            let opcodes = cruncher.opcodes(interp)?;
            if let Some(state) = self.compare.as_mut() {
                state.opcodes = Some(opcodes);
            }
        }
        let Some(state) = self.compare.as_mut() else {
            return Ok(false);
        };
        let Some(opcodes) = state.opcodes.as_mut() else {
            return Ok(false);
        };
        let Some(&(tag, alo, ahi, blo, bhi)) = opcodes.codes.get(state.next) else {
            if let Some(err) = opcodes.error.take() {
                self.compare = None;
                return Err(err);
            }
            self.compare = None;
            return Ok(false);
        };
        state.next += 1;
        let to_i = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        let r = Range {
            alo: to_i(alo),
            ahi: to_i(ahi),
            blo: to_i(blo),
            bhi: to_i(bhi),
        };
        let task = match tag {
            Tag::Replace => self.replace_call(interp, NativeId::FancyReplace, r)?,
            Tag::Delete => self.dump(interp, "-", Side::A, r.alo, r.ahi)?,
            Tag::Insert => self.dump(interp, "+", Side::B, r.blo, r.bhi)?,
            Tag::Equal => self.dump(interp, " ", Side::A, r.alo, r.ahi)?,
        };
        self.stack.push(task);
        Ok(true)
    }

    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            let Some(task) = self.stack.pop() else {
                if self.next_opcode(interp)? {
                    continue;
                }
                return Ok(None);
            };
            match task {
                Task::Lines(mut lines) => {
                    if let Some(line) = lines.pop_front() {
                        if !lines.is_empty() {
                            self.stack.push(Task::Lines(lines));
                        }
                        return Ok(Some(line));
                    }
                }
                Task::Iter(iter) => {
                    if let Some(line) = iter.next(interp)? {
                        self.stack.push(Task::Iter(iter));
                        return Ok(Some(line));
                    }
                }
                Task::Dump { tag, x, i, hi } => {
                    if i < hi {
                        let elt = item(interp, &x, i)?;
                        let line = dump_line(interp, &tag, &elt)?;
                        self.stack.push(Task::Dump {
                            tag,
                            x,
                            i: i + 1,
                            hi,
                        });
                        return Ok(Some(line));
                    }
                }
                Task::PlainReplace(r) => self.plain_replace(interp, r)?,
                Task::FancyReplace(r) => self.fancy_replace(interp, r)?,
                Task::FancyHelper(r) => {
                    let task = self.replace_call(interp, NativeId::FancyHelper, r)?;
                    self.stack.push(task);
                }
                Task::FancyHelperBody(r) => self.fancy_helper(interp, r)?,
                Task::Pair {
                    cruncher,
                    best_i,
                    best_j,
                    identical,
                } => self.pair(interp, *cruncher, best_i, best_j, identical)?,
                Task::Qformat(lines) => {
                    let lines = qformat(interp, lines)?;
                    self.stack.push(Task::Lines(lines));
                }
            }
        }
    }

    /// `_plain_replace`.
    fn plain_replace(&mut self, interp: &mut Interpreter, r: Range) -> Result<()> {
        if !(r.alo < r.ahi && r.blo < r.bhi) {
            return Err(PyError::named("AssertionError", String::new()));
        }
        // Dump the shorter block first.
        let (first, second) = if r.bhi - r.blo < r.ahi - r.alo {
            (
                self.dump(interp, "+", Side::B, r.blo, r.bhi)?,
                self.dump(interp, "-", Side::A, r.alo, r.ahi)?,
            )
        } else {
            (
                self.dump(interp, "-", Side::A, r.alo, r.ahi)?,
                self.dump(interp, "+", Side::B, r.blo, r.bhi)?,
            )
        };
        self.stack.push(second);
        self.stack.push(first);
        Ok(())
    }

    /// `_fancy_helper`.
    fn fancy_helper(&mut self, interp: &mut Interpreter, r: Range) -> Result<()> {
        let task = if r.alo < r.ahi {
            if r.blo < r.bhi {
                self.replace_call(interp, NativeId::FancyReplace, r)?
            } else {
                self.dump(interp, "-", Side::A, r.alo, r.ahi)?
            }
        } else if r.blo < r.bhi {
            self.dump(interp, "+", Side::B, r.blo, r.bhi)?
        } else {
            return Ok(());
        };
        self.stack.push(task);
        Ok(())
    }

    /// `_fancy_replace` up to the synch point: search the blocks for the
    /// best-matching pair of lines.
    fn fancy_replace(&mut self, interp: &mut Interpreter, r: Range) -> Result<()> {
        // Don't synch up unless the lines have a similarity score of at least
        // cutoff; best_ratio tracks the best score seen so far.
        let mut best_ratio = Value::float(0.74);
        let cutoff = Value::float(0.75);
        let charjunk = interp.get_attr(&self.this, "charjunk")?;
        let mut cruncher = Cruncher::new(interp, Some(charjunk), None, None)?;
        let mut eq: Option<(i64, i64)> = None;
        let mut best: Option<(i64, i64)> = None;

        // Search for the pair that matches best without being identical.
        for j in r.blo..r.bhi {
            let bj = item(interp, &self.b, j)?;
            cruncher.set_seq2(interp, bj.clone())?;
            for i in r.alo..r.ahi {
                let ai = item(interp, &self.a, i)?;
                if equal(interp, &ai, &bj)? {
                    if eq.is_none() {
                        eq = Some((i, j));
                    }
                    continue;
                }
                cruncher.set_seq1(interp, ai)?;
                // Use the quick upper bounds first.
                let rq = cruncher.real_quick_ratio(interp)?;
                if !greater(interp, &rq, &best_ratio)? {
                    continue;
                }
                let q = cruncher.quick_ratio(interp)?;
                if !greater(interp, &q, &best_ratio)? {
                    continue;
                }
                let full = cruncher.ratio(interp)?;
                if !greater(interp, &full, &best_ratio)? {
                    continue;
                }
                best_ratio = cruncher.ratio(interp)?;
                best = Some((i, j));
            }
        }
        let (best_i, best_j, identical) = if compare(interp, &best_ratio, BinaryOp::Lt, &cutoff)? {
            // No non-identical "pretty close" pair.
            let Some((i, j)) = eq else {
                // No identical pair either -- treat it as a straight replace.
                let task = self.replace_call(interp, NativeId::PlainReplace, r)?;
                self.stack.push(task);
                return Ok(());
            };
            // No close pair, but an identical pair -- synch up on that.
            (i, j, true)
        } else {
            // There's a close pair, so forget the identical pair (if any).
            let (i, j) = best.unwrap_or((r.alo, r.blo));
            (i, j, false)
        };

        // Pump out diffs from after the synch point (looked up last).
        self.stack.push(Task::FancyHelper(Range {
            alo: best_i + 1,
            ahi: r.ahi,
            blo: best_j + 1,
            bhi: r.bhi,
        }));
        self.stack.push(Task::Pair {
            cruncher: Box::new(cruncher),
            best_i,
            best_j,
            identical,
        });
        // Pump out diffs from before the synch point.
        let left = self.replace_call(
            interp,
            NativeId::FancyHelper,
            Range {
                alo: r.alo,
                ahi: best_i,
                blo: r.blo,
                bhi: best_j,
            },
        )?;
        self.stack.push(left);
        Ok(())
    }

    /// Intraline marking of the synch pair.
    fn pair(
        &mut self,
        interp: &mut Interpreter,
        mut cruncher: Cruncher,
        best_i: i64,
        best_j: i64,
        identical: bool,
    ) -> Result<()> {
        let aelt = item(interp, &self.a, best_i)?;
        let belt = item(interp, &self.b, best_j)?;
        if identical {
            // The synch pair is identical.
            let line = prefixed(interp, "  ", &aelt)?;
            self.stack.push(Task::Lines(VecDeque::from([line])));
            return Ok(());
        }
        // Pump out a '-', '?', '+', '?' quad for the synched lines.
        let mut atags = String::new();
        let mut btags = String::new();
        cruncher.set_seqs(interp, aelt.clone(), belt.clone())?;
        let opcodes = cruncher.opcodes(interp)?;
        for &(tag, ai1, ai2, bj1, bj2) in opcodes.codes.iter() {
            let (la, lb) = (ai2.saturating_sub(ai1), bj2.saturating_sub(bj1));
            match tag {
                Tag::Replace => {
                    atags.extend(std::iter::repeat_n('^', la));
                    btags.extend(std::iter::repeat_n('^', lb));
                }
                Tag::Delete => atags.extend(std::iter::repeat_n('-', la)),
                Tag::Insert => btags.extend(std::iter::repeat_n('+', lb)),
                Tag::Equal => {
                    atags.extend(std::iter::repeat_n(' ', la));
                    btags.extend(std::iter::repeat_n(' ', lb));
                }
            }
        }
        if let Some(err) = opcodes.error {
            return Err(err);
        }
        let args = [aelt, belt, Value::string(atags), Value::string(btags)];
        let task = match resolve(interp, &self.this, NativeId::Qformat)? {
            None => Task::Qformat(args),
            Some(callee) => {
                let g = call(interp, callee, &args)?;
                Task::Iter(PyIter::new(interp, &g)?)
            }
        };
        self.stack.push(task);
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Side {
    A,
    B,
}

/// `ratio > best_ratio`.
fn greater(interp: &mut Interpreter, ratio: &Value, best: &Value) -> Result<bool> {
    if let (ValueKind::Float(r), ValueKind::Float(b)) = (ratio.kind(), best.kind()) {
        return Ok(r > b);
    }
    compare(interp, ratio, BinaryOp::Gt, best)
}

/// `'%s %s' % (tag, elt)`.
fn dump_line(interp: &mut Interpreter, tag: &Value, elt: &Value) -> Result<Value> {
    if let (Some(t), Some(e)) = (tag.as_str(), elt.as_str()) {
        let mut out = String::with_capacity(t.len() + 1 + e.len());
        out.push_str(t);
        out.push(' ');
        out.push_str(e);
        return Ok(Value::string(out));
    }
    let t = str_text(interp, tag)?;
    let e = str_text(interp, elt)?;
    Ok(Value::string(format!("{t} {e}")))
}

/// `_keep_original_ws(s, tag_s)`.
pub(super) fn keep_original_ws(
    interp: &mut Interpreter,
    s: &Value,
    tag_s: &Value,
) -> Result<Value> {
    if let (Some(s), Some(tags)) = (s.as_str(), tag_s.as_str()) {
        let out: String = s
            .chars()
            .zip(tags.chars())
            .map(|(c, tag_c)| {
                if tag_c == ' ' && pyrust_builtins::string::is_python_space_cp(c as u32) {
                    c
                } else {
                    tag_c
                }
            })
            .collect();
        return Ok(Value::string(out));
    }
    let chars = PyIter::new(interp, s)?;
    let tags = PyIter::new(interp, tag_s)?;
    let mut pieces = Vec::new();
    let space = Value::string(" ");
    loop {
        let Some(c) = chars.next(interp)? else { break };
        let Some(tag_c) = tags.next(interp)? else {
            break;
        };
        let keep = compare(interp, &tag_c, BinaryOp::Eq, &space)? && {
            let verdict = call_method(interp, &c, "isspace", &[])?;
            truthy(interp, &verdict)?
        };
        pieces.push(if keep { c } else { tag_c });
    }
    call_method(interp, &Value::string(""), "join", &[Value::list(pieces)])
}

/// `s.rstrip()`.
fn rstrip(interp: &mut Interpreter, s: &Value) -> Result<Value> {
    if let Some(text) = s.as_str() {
        return Ok(Value::string(text.trim_end_matches(|c: char| {
            pyrust_builtins::string::is_python_space_cp(c as u32)
        })));
    }
    call_method(interp, s, "rstrip", &[])
}

/// The lines of `_qformat(aline, bline, atags, btags)`.
fn qformat(
    interp: &mut Interpreter,
    [aline, bline, atags, btags]: [Value; 4],
) -> Result<VecDeque<Value>> {
    let atags = keep_original_ws(interp, &aline, &atags)?;
    let atags = rstrip(interp, &atags)?;
    let btags = keep_original_ws(interp, &bline, &btags)?;
    let btags = rstrip(interp, &btags)?;
    let mut lines = VecDeque::new();
    lines.push_back(prefixed(interp, "- ", &aline)?);
    if truthy(interp, &atags)? {
        lines.push_back(question_line(interp, &atags)?);
    }
    lines.push_back(prefixed(interp, "+ ", &bline)?);
    if truthy(interp, &btags)? {
        lines.push_back(question_line(interp, &btags)?);
    }
    Ok(lines)
}

/// `f"? {tags}\n"`.
fn question_line(interp: &mut Interpreter, tags: &Value) -> Result<Value> {
    let text = match tags.as_str() {
        Some(text) => text.to_string(),
        None => {
            let formatted = call_builtin(interp, "format", std::slice::from_ref(tags))?;
            str_of(&formatted).unwrap_or_default()
        }
    };
    Ok(Value::string(format!("? {text}\n")))
}

impl GenBody for Machine {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        Machine::step(self, interp)
    }
}

// --- the Python-visible methods ------------------------------------------------------------

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::DIFFER_INIT, args)?;
    let this = bound.or_none(0);
    let linejunk = bound.or_none(1);
    let charjunk = bound.or_none(2);
    interp.assign_attr(this.clone(), "linejunk", linejunk)?;
    interp.assign_attr(this, "charjunk", charjunk)?;
    Ok(Value::none())
}

/// `Differ.compare(self, a, b)`.
pub(super) fn compare_method(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::DIFFER_COMPARE, args)?;
    let this = bound.or_none(0);
    let a = bound.or_none(1);
    let b = bound.or_none(2);
    let mut machine = Machine::new(this, a, b);
    machine.compare = Some(CompareLoop {
        opcodes: None,
        next: 0,
    });
    Ok(generator(machine))
}

/// `Differ._dump(self, tag, x, lo, hi)`.
pub(super) fn dump_method(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::DIFFER_DUMP, args)?;
    let this = bound.or_none(0);
    let tag = bound.or_none(1);
    let x = bound.or_none(2);
    let lo = bound.or_none(3);
    let hi = bound.or_none(4);
    Ok(generator(LazyStart {
        start: Some(Box::new(move |interp: &mut Interpreter| {
            let lo = index_i64(interp, &lo)?;
            let hi = index_i64(interp, &hi)?;
            let mut machine = Machine::new(this, x.clone(), Value::none());
            machine.stack.push(Task::Dump { tag, x, i: lo, hi });
            Ok(machine)
        })),
        machine: None,
    }))
}

/// Builds a [`Machine`] at the generator's first step.
type StartFn = Box<dyn FnOnce(&mut Interpreter) -> Result<Machine>>;

/// A `Differ` generator whose arguments are converted at its first step
/// (where the source's `range()` / comparisons would raise).
struct LazyStart {
    start: Option<StartFn>,
    machine: Option<Machine>,
}

impl GenBody for LazyStart {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(start) = self.start.take() {
            self.machine = Some(start(interp)?);
        }
        match self.machine.as_mut() {
            Some(machine) => machine.step(interp),
            None => Ok(None),
        }
    }
}

/// `(a, alo, ahi, b, blo, bhi)` of a bound `_plain_replace` /
/// `_fancy_replace` / `_fancy_helper` call.
fn range_method(
    _interp: &mut Interpreter,
    sig: &'static args::Sig,
    args: &[ExpandedCallArg],
    task: fn(Range) -> Task,
) -> Result<Value> {
    let mut bound = bind(sig, args)?;
    let this = bound.or_none(0);
    let a = bound.or_none(1);
    let alo = bound.or_none(2);
    let ahi = bound.or_none(3);
    let b = bound.or_none(4);
    let blo = bound.or_none(5);
    let bhi = bound.or_none(6);
    Ok(generator(LazyStart {
        start: Some(Box::new(move |interp: &mut Interpreter| {
            let r = Range {
                alo: index_i64(interp, &alo)?,
                ahi: index_i64(interp, &ahi)?,
                blo: index_i64(interp, &blo)?,
                bhi: index_i64(interp, &bhi)?,
            };
            let mut machine = Machine::new(this, a, b);
            machine.stack.push(task(r));
            Ok(machine)
        })),
        machine: None,
    }))
}

pub(super) fn plain_replace_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    range_method(
        interp,
        &args::DIFFER_PLAIN_REPLACE,
        args,
        Task::PlainReplace,
    )
}

pub(super) fn fancy_replace_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    range_method(
        interp,
        &args::DIFFER_FANCY_REPLACE,
        args,
        Task::FancyReplace,
    )
}

pub(super) fn fancy_helper_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    range_method(
        interp,
        &args::DIFFER_FANCY_HELPER,
        args,
        Task::FancyHelperBody,
    )
}

/// `Differ._qformat(self, aline, bline, atags, btags)`.
pub(super) fn qformat_method(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::DIFFER_QFORMAT, args)?;
    let this = bound.or_none(0);
    let lines = [
        bound.or_none(1),
        bound.or_none(2),
        bound.or_none(3),
        bound.or_none(4),
    ];
    let mut machine = Machine::new(this, Value::none(), Value::none());
    machine.stack.push(Task::Qformat(lines));
    Ok(generator(machine))
}

// --- module functions ------------------------------------------------------------------------

/// `ndiff(a, b, linejunk=None, charjunk=IS_CHARACTER_JUNK)`.
pub(super) fn ndiff(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::NDIFF, args)?;
    let a = bound.or_none(0);
    let b = bound.or_none(1);
    let linejunk = bound.or_none(2);
    let charjunk = bound.or(3, stock_character_junk);
    let differ = global(interp, "Differ")?;
    let instance = call(interp, differ, &[linejunk, charjunk])?;
    call_method(interp, &instance, "compare", &[a, b])
}

/// The module's own `IS_CHARACTER_JUNK` (the `charjunk` default).
pub(super) fn stock_character_junk() -> Value {
    Value::builtin_function("difflib.IS_CHARACTER_JUNK")
}

/// `Differ(linejunk, charjunk).compare(a, b)` for the module's `_mdiff`.
pub(super) fn ndiff_lines(
    interp: &mut Interpreter,
    a: Value,
    b: Value,
    linejunk: Value,
    charjunk: Value,
) -> Result<Value> {
    let ndiff = global(interp, "ndiff")?;
    if super::dispatch::is_stock_ndiff(&ndiff) {
        let differ = global(interp, "Differ")?;
        if is_stock(&differ, |state| &state.differ) {
            let instance = call(interp, differ, &[linejunk, charjunk])?;
            return call_method(interp, &instance, "compare", &[a, b]);
        }
    }
    call(interp, ndiff, &[a, b, linejunk, charjunk])
}

/// `IS_LINE_JUNK(line, pat=re.compile(r"\s*(?:#\s*)?$").match)`.
pub(super) fn is_line_junk(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::IS_LINE_JUNK, args)?;
    let line = bound.or_none(0);
    if let Some(pat) = bound.take(1) {
        let found = call(interp, pat, &[line])?;
        return Ok(Value::bool_(!found.is_none()));
    }
    match str_of(&line) {
        Some(text) => Ok(Value::bool_(is_line_junk_text(&text))),
        None if matches!(line.kind(), ValueKind::Bytes(_))
            || <crate::interpreter::builtin_args::PyBytesLike<'_> as crate::interpreter::builtin_args::FromValue>::matches(&line) =>
        {
            Err(type_error(
                "cannot use a string pattern on a bytes-like object",
            ))
        }
        None => Err(type_error(format!(
            "expected string or bytes-like object, got '{}'",
            type_name(&line)
        ))),
    }
}

/// `IS_CHARACTER_JUNK(ch, ws=" \t")`: `ch in ws`.
pub(super) fn is_character_junk(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::IS_CHARACTER_JUNK, args)?;
    let ch = bound.or_none(0);
    let ws = bound.or(1, || Value::string(" \t"));
    if let (Some(c), Some(w)) = (ch.as_str(), ws.as_str()) {
        return Ok(Value::bool_(w.contains(c)));
    }
    let found = interp.eval_binary(ch, BinaryOp::In, ws)?;
    Ok(Value::bool_(truthy(interp, &found)?))
}

/// `_keep_original_ws(s, tag_s)`.
pub(super) fn keep_original_ws_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::KEEP_ORIGINAL_WS, args)?;
    let s = bound.or_none(0);
    let tag_s = bound.or_none(1);
    keep_original_ws(interp, &s, &tag_s)
}

/// `restore(delta, which)`.
struct Restore {
    delta: Value,
    which: Value,
    running: Option<(PyIter, Value)>,
}

impl Restore {
    fn start(&mut self, interp: &mut Interpreter) -> Result<(PyIter, Value)> {
        let key = call_builtin(interp, "int", std::slice::from_ref(&self.which))?;
        let tag = match small_int(&key) {
            Some(1) => "- ",
            Some(2) => "+ ",
            _ => {
                let msg = percent(
                    interp,
                    "unknown delta choice (must be 1 or 2): %r",
                    self.which.clone(),
                )?;
                let exc = builtin_exception(interp, "ValueError", &[msg])?;
                let context = builtin_exception(interp, "KeyError", &[key])?;
                chain_exception(interp, &exc, context, Value::none())?;
                return Err(PyError::raised(exc));
            }
        };
        let iter = PyIter::new(interp, &self.delta)?;
        Ok((iter, Value::string(tag)))
    }
}

/// `line[:2] in ("  ", tag)`.
fn has_prefix(interp: &mut Interpreter, line: &Value, tag: &Value) -> Result<Option<Value>> {
    if let (Some(text), Some(tag)) = (line.as_str(), tag.as_str()) {
        let mut chars = text.char_indices();
        let cut = chars.nth(2).map_or(text.len(), |(i, _)| i);
        let head = &text[..cut];
        if head == "  " || head == tag {
            return Ok(Some(Value::string(&text[cut..])));
        }
        return Ok(None);
    }
    let slice =
        |lo: Option<Value>, hi: Option<Value>| crate::interpreter::make_slice_value(lo, hi, None);
    let head = crate::builtin_modules::operator::getitem_value(
        interp,
        line.clone(),
        slice(None, Some(Value::int(2))),
    )?;
    let prefixes = Value::tuple(vec![Value::string("  "), tag.clone()]);
    let found = interp.eval_binary(head, BinaryOp::In, prefixes)?;
    if !truthy(interp, &found)? {
        return Ok(None);
    }
    let rest = crate::builtin_modules::operator::getitem_value(
        interp,
        line.clone(),
        slice(Some(Value::int(2)), None),
    )?;
    Ok(Some(rest))
}

impl GenBody for Restore {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.running.is_none() {
            self.running = Some(self.start(interp)?);
        }
        let Some((iter, tag)) = self.running.as_ref() else {
            return Ok(None);
        };
        while let Some(line) = iter.next(interp)? {
            if let Some(rest) = has_prefix(interp, &line, tag)? {
                return Ok(Some(rest));
            }
        }
        Ok(None)
    }
}

pub(super) fn restore(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::RESTORE, args)?;
    let delta = bound.or_none(0);
    let which = bound.or_none(1);
    Ok(generator(Restore {
        delta,
        which,
        running: None,
    }))
}
