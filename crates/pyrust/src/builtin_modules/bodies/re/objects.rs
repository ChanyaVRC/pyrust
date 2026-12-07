//! `re.Pattern`, `re.Match` and the scanner object: the `_sre` object layer
//! (`Modules/_sre/sre.c`) on top of the native matcher.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use smallvec::SmallVec;

use super::api::{self, index_error, type_error};
use super::compiler::Program;
use super::template::{self, Filter};
use super::vm::{Bytes, Exec, Machine, Utf8};
use crate::builtin_modules::bz2::support::call;
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::builtin_modules::threading::args::{parse_optional, receiver};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike, PyIndex};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, ProviderIterator, builtin_data_backing, value_type_name_str,
};
use crate::value::{PyDict, PyInstance, PyKey, Value, ValueKind};

/// What a compiled pattern can be matched against.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PatternKind {
    Str,
    Bytes,
    /// Compiled from a parse tree (`re.Scanner`): `pattern` is `None`.
    Either,
}

/// The state of a `re.Pattern` object.
pub(crate) struct PatternData {
    pub(super) prog: Program,
    /// The `pattern` attribute: the object the pattern was compiled from.
    pub(super) pattern: Value,
    pub(super) flags: u32,
    pub(super) groups: usize,
    pub(super) groupindex: IndexMap<String, u32>,
    /// `indexgroup`: the name of every group, by group number.
    pub(super) indexgroup: Vec<Option<String>>,
    pub(super) kind: PatternKind,
    /// Matcher scratch state, reused across calls.
    pool: RefCell<Vec<Machine>>,
    /// Compiled replacement templates (`re._compile_template`'s cache).
    pub(super) templates: RefCell<Vec<(template::TemplateKey, Rc<template::Template>)>>,
}

impl PatternData {
    pub(crate) fn new(
        prog: Program,
        pattern: Value,
        flags: u32,
        groups: usize,
        groupindex: IndexMap<String, u32>,
        kind: PatternKind,
    ) -> Self {
        let mut indexgroup = vec![None; groups + 1];
        for (name, &index) in &groupindex {
            if let Some(slot) = indexgroup.get_mut(index as usize) {
                *slot = Some(name.clone());
            }
        }
        PatternData {
            prog,
            pattern,
            flags,
            groups,
            groupindex,
            indexgroup,
            kind,
            pool: RefCell::new(Vec::new()),
            templates: RefCell::new(Vec::new()),
        }
    }
}

const PATTERN_TP_NAME: &str = "re.Pattern";
const MATCH_TP_NAME: &str = "re.Match";
const SCANNER_TP_NAME: &str = "_sre.SRE_Scanner";

fn descriptor_error(method: &str, tp_name: &str, value: &Value) -> PyError {
    type_error(format!(
        "descriptor '{method}' for '{tp_name}' objects doesn't apply to a '{}' object",
        value_type_name_str(value)
    ))
}

/// The state of a `re.Pattern` instance.
pub(super) fn pattern_data(value: &Value) -> Option<Rc<PatternData>> {
    if !matches!(value.kind(), ValueKind::PyInstance(_)) {
        return None;
    }
    with_native_state::<Rc<PatternData>, _>(value, PATTERN_TP_NAME, |data| Ok(Rc::clone(data))).ok()
}

fn pattern_self(value: &Value, method: &str) -> Result<Rc<PatternData>> {
    pattern_data(value).ok_or_else(|| descriptor_error(method, PATTERN_TP_NAME, value))
}

/// Wrap compiled pattern state in a new `re.Pattern` instance.
pub(crate) fn new_pattern(data: PatternData) -> Result<Value> {
    let state = api::state()?;
    let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(&state.pattern_class),
        attrs: pyrust_core::InstanceAttrs::new(),
    })));
    set_native_state(&instance, Rc::new(data))?;
    Ok(instance)
}

// ---------------------------------------------------------------------------
// Subjects
// ---------------------------------------------------------------------------

/// A string being matched (`state_init` / `getstring`).
pub(super) struct Subject {
    /// The object passed by the caller (`Match.string`).
    pub(super) original: Value,
    /// The exact `str` or `bytes` value holding the characters.
    data: Value,
    pub(super) is_bytes: bool,
    /// A non-ASCII `str`: positions are UTF-8 byte offsets.
    pub(super) wide: bool,
    /// The length in characters.
    pub(super) chars: usize,
    /// `original` is an exact `str` / `bytes` object.
    exact: bool,
}

impl Subject {
    pub(super) fn new(
        interp: &mut Interpreter,
        pat: &PatternData,
        string: &Value,
    ) -> Result<Subject> {
        let (data, is_bytes, exact) = if string.is_str() {
            (string.clone(), false, true)
        } else if matches!(string.kind(), ValueKind::Bytes(_)) {
            (string.clone(), true, true)
        } else if let Some(backing) = builtin_data_backing(string).filter(Value::is_str) {
            (backing, false, false)
        } else {
            match PyBytesLike::try_from_value_with_interp(interp, string, "", "") {
                Ok(buffer) => (Value::bytes(buffer.into_vec()), true, false),
                Err(_) => {
                    return Err(type_error(format!(
                        "expected string or bytes-like object, got '{}'",
                        value_type_name_str(string)
                    )));
                }
            }
        };
        if is_bytes && pat.kind == PatternKind::Str {
            return Err(type_error(
                "cannot use a string pattern on a bytes-like object",
            ));
        }
        if !is_bytes && pat.kind == PatternKind::Bytes {
            return Err(type_error(
                "cannot use a bytes pattern on a string-like object",
            ));
        }
        let (wide, chars) = if is_bytes {
            let len = match data.kind() {
                ValueKind::Bytes(bytes) => bytes.len(),
                _ => 0,
            };
            (false, len)
        } else {
            (!data.str_is_ascii(), data.str_codepoint_len())
        };
        Ok(Subject {
            original: string.clone(),
            data,
            is_bytes,
            wide,
            chars,
            exact,
        })
    }

    /// The UTF-8 text or the bytes of the subject.
    pub(super) fn units(&self) -> &[u8] {
        match self.data.kind() {
            ValueKind::Bytes(bytes) => bytes.as_slice(),
            ValueKind::Str(text) => text.as_bytes(),
            _ => &[],
        }
    }

    /// The unit offset of character index `index` (`index <= chars`).
    fn unit_of(&self, index: usize) -> usize {
        if !self.wide || index == 0 {
            index
        } else if index >= self.chars {
            self.units().len()
        } else {
            self.data.str_codepoint_byte_offset(index)
        }
    }

    /// `getslice`: the characters between two unit offsets.
    pub(super) fn slice(&self, from: usize, to: usize) -> Value {
        let units = self.units();
        if self.exact && from == 0 && to == units.len() {
            return self.original.clone();
        }
        if self.is_bytes {
            Value::bytes(units[from..to].to_vec())
        } else {
            match self.data.as_str() {
                Some(text) => Value::string(&text[from..to]),
                None => Value::string(""),
            }
        }
    }

    pub(super) fn text(&self, from: usize, to: usize) -> &[u8] {
        &self.units()[from..to]
    }

    /// The text between two unit offsets of a `str` subject.
    pub(super) fn str_slice(&self, from: usize, to: usize) -> &str {
        match self.data.as_str() {
            Some(text) => &text[from..to],
            None => "",
        }
    }

    /// An empty string of the subject's type.
    pub(super) fn empty(&self) -> Value {
        if self.is_bytes {
            Value::bytes(Vec::new())
        } else {
            Value::string("")
        }
    }
}

/// Number of characters in a run of UTF-8 units.
fn count_chars(units: &[u8]) -> usize {
    units.iter().filter(|&&b| b & 0xC0 != 0x80).count()
}

/// A matcher state over one subject (`SRE_STATE`).
pub(super) struct Scan {
    pub(super) pat: Rc<PatternData>,
    pub(super) subj: Rc<Subject>,
    machine: Option<Machine>,
    /// `state->start` as a unit offset; `None` once a scanner is exhausted.
    start: Option<usize>,
    /// `state->end` as a unit offset.
    end: usize,
    must_advance: bool,
    /// `pos` / `endpos` in characters, as `Match.pos` / `Match.endpos` report.
    pub(super) pos: usize,
    pub(super) endpos: usize,
    /// A known (unit offset, character index) pair.
    anchor: (usize, usize),
}

impl Drop for Scan {
    fn drop(&mut self) {
        if let Some(machine) = self.machine.take()
            && let Ok(mut pool) = self.pat.pool.try_borrow_mut()
            && pool.len() < 4
        {
            pool.push(machine);
        }
    }
}

impl Scan {
    pub(super) fn new(pat: Rc<PatternData>, subj: Rc<Subject>, pos: isize, endpos: isize) -> Scan {
        let length = subj.chars as isize;
        let pos = pos.clamp(0, length) as usize;
        let endpos = endpos.clamp(0, length) as usize;
        let start = subj.unit_of(pos);
        let end = subj.unit_of(endpos);
        let machine = pat
            .pool
            .try_borrow_mut()
            .ok()
            .and_then(|mut pool| pool.pop())
            .unwrap_or_else(|| Machine::new(&pat.prog));
        Scan {
            pat,
            subj,
            machine: Some(machine),
            start: Some(start),
            end,
            must_advance: false,
            pos,
            endpos,
            anchor: (start, pos),
        }
    }

    fn machine(&self) -> &Machine {
        self.machine.as_ref().expect("re: matcher state present")
    }

    /// `sre_search` from `start`.
    fn run_search(&mut self, start: usize) -> Option<(usize, usize)> {
        let prog = &self.pat.prog;
        let units = self.subj.units();
        let machine = self.machine.as_mut()?;
        if self.subj.wide {
            Exec {
                prog,
                text: Utf8(units),
                end: self.end,
            }
            .search(machine, start, self.must_advance)
        } else {
            Exec {
                prog,
                text: Bytes(units),
                end: self.end,
            }
            .search(machine, start, self.must_advance)
        }
    }

    /// `sre_match` at `start`.
    fn run_match(&mut self, start: usize, match_all: bool) -> Option<(usize, usize)> {
        let prog = &self.pat.prog;
        let units = self.subj.units();
        let machine = self.machine.as_mut()?;
        let stop = if self.subj.wide {
            Exec {
                prog,
                text: Utf8(units),
                end: self.end,
            }
            .run(machine, start, match_all, self.must_advance)
        } else {
            Exec {
                prog,
                text: Bytes(units),
                end: self.end,
            }
            .run(machine, start, match_all, self.must_advance)
        };
        stop.map(|stop| (start, stop))
    }

    /// One step of an iteration: the next match from the current start, by
    /// searching or by matching in place.  Updates `start` / `must_advance`
    /// as `pattern_subx` / `scanner_search` do.
    pub(super) fn step(&mut self, search: bool) -> Option<(usize, usize)> {
        let start = self.start?;
        let found = if search {
            self.run_search(start)
        } else {
            self.run_match(start, false)
        };
        match found {
            Some((from, to)) => {
                self.must_advance = to == from;
                self.start = Some(to);
                Some((from, to))
            }
            None => {
                self.start = None;
                None
            }
        }
    }

    /// The character index of a unit offset.
    fn char_of(&self, unit: usize) -> usize {
        if !self.subj.wide {
            return unit;
        }
        let (anchor_unit, anchor_char) = self.anchor;
        let units = self.subj.units();
        if unit >= anchor_unit {
            anchor_char + count_chars(&units[anchor_unit..unit.min(units.len())])
        } else {
            anchor_char - count_chars(&units[unit..anchor_unit])
        }
    }

    fn move_anchor(&mut self, unit: usize) {
        if self.subj.wide {
            self.anchor = (unit, self.char_of(unit));
        }
    }

    /// The unit span of group `index` (1-based) of the last match.
    fn group_units(&self, index: usize) -> Option<(usize, usize)> {
        self.machine().marks(index - 1)
    }

    /// `state_getslice(state, index, string, empty)`.
    fn group_slice(&self, index: usize, empty: bool) -> Value {
        match self.group_units(index) {
            Some((from, to)) if from <= to => self.subj.slice(from, to),
            _ if empty => self.subj.empty(),
            _ => Value::none(),
        }
    }

    /// `pattern_new_match`: a `re.Match` for the match `found`.
    pub(super) fn new_match(&mut self, pattern: &Value, found: (usize, usize)) -> Result<Value> {
        let groups = self.pat.groups;
        self.move_anchor(found.0);
        let wide = self.subj.wide;
        let mut regs: Regs = SmallVec::with_capacity(groups + 1);
        let mut uregs: Vec<(usize, usize)> = Vec::with_capacity(if wide { groups + 1 } else { 0 });
        regs.push((
            self.char_of(found.0) as isize,
            self.char_of(found.1) as isize,
        ));
        if wide {
            uregs.push(found);
        }
        for index in 1..=groups {
            match self.group_units(index) {
                Some((from, to)) => {
                    if from > to {
                        return Err(PyError::named(
                            "SystemError",
                            "The span of capturing group is wrong, please report a bug for the re module."
                                .to_string(),
                        ));
                    }
                    regs.push((self.char_of(from) as isize, self.char_of(to) as isize));
                    if wide {
                        uregs.push((from, to));
                    }
                }
                None => {
                    regs.push((-1, -1));
                    if wide {
                        uregs.push((0, 0));
                    }
                }
            }
        }
        self.move_anchor(found.1);
        let data = MatchData {
            pattern: pattern.clone(),
            pat: Rc::clone(&self.pat),
            subj: Rc::clone(&self.subj),
            pos: self.pos,
            endpos: self.endpos,
            regs,
            uregs: wide.then_some(uregs),
            lastindex: self.machine().lastindex,
            regs_value: RefCell::new(None),
        };
        let state = api::state()?;
        let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class: Rc::clone(&state.match_class),
            attrs: pyrust_core::InstanceAttrs::new(),
        })));
        set_native_state(&instance, Rc::new(data))?;
        Ok(instance)
    }
}

// ---------------------------------------------------------------------------
// Argument handling
// ---------------------------------------------------------------------------

/// `PyArg_ParseTupleAndKeywords` with `required` leading arguments.
fn parse_args(
    fname: &str,
    kwlist: &[&str],
    required: usize,
    rest: &[ExpandedCallArg],
) -> Result<Vec<Option<Value>>> {
    // `_PyArg_UnpackKeywords` reports a missing required argument before an
    // unknown keyword.
    let positional = rest.iter().filter(|arg| arg.name.is_none()).count();
    if rest.len() <= kwlist.len() {
        for (i, name) in kwlist.iter().enumerate().take(required).skip(positional) {
            if !rest.iter().any(|arg| arg.name.as_deref() == Some(*name)) {
                return Err(type_error(format!(
                    "{fname}() missing required argument '{name}' (pos {})",
                    i + 1
                )));
            }
        }
    }
    parse_optional(fname, kwlist, rest)
}

/// `METH_NOARGS` / `METH_O` arity of `__copy__` / `__deepcopy__`.
fn copy_arity(tp_name: &str, method: &str, rest: &[ExpandedCallArg]) -> Result<()> {
    let expected = usize::from(method == "__deepcopy__");
    if rest.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error(format!(
            "{tp_name}.{method}() takes no keyword arguments"
        )));
    }
    if rest.len() != expected {
        return Err(type_error(if expected == 0 {
            format!(
                "{tp_name}.{method}() takes no arguments ({} given)",
                rest.len()
            )
        } else {
            format!(
                "{tp_name}.{method}() takes exactly one argument ({} given)",
                rest.len()
            )
        }));
    }
    Ok(())
}

/// A `Py_ssize_t` argument.
pub(super) fn ssize(interp: &mut Interpreter, value: &Value) -> Result<isize> {
    let index = PyIndex::try_from_value_with_interp(interp, value, "", "")?;
    index.as_isize().ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t".to_string(),
        )
    })
}

fn opt_ssize(interp: &mut Interpreter, value: &Option<Value>, default: isize) -> Result<isize> {
    match value {
        Some(value) => ssize(interp, value),
        None => Ok(default),
    }
}

fn required(slot: &Option<Value>) -> Value {
    slot.clone().unwrap_or_else(Value::none)
}

/// `(string, pos=0, endpos=sys.maxsize)` bound into a matcher state.
fn scan_args(
    interp: &mut Interpreter,
    pat: &Rc<PatternData>,
    fname: &str,
    rest: &[ExpandedCallArg],
) -> Result<Scan> {
    // The common call shape: one positional string.
    if let [only] = rest
        && only.name.is_none()
    {
        let subj = Subject::new(interp, pat, &only.value)?;
        return Ok(Scan::new(Rc::clone(pat), Rc::new(subj), 0, isize::MAX));
    }
    let slots = parse_args(fname, &["string", "pos", "endpos"], 1, rest)?;
    let pos = opt_ssize(interp, &slots[1], 0)?;
    let endpos = opt_ssize(interp, &slots[2], isize::MAX)?;
    let subj = Subject::new(interp, pat, &required(&slots[0]))?;
    Ok(Scan::new(Rc::clone(pat), Rc::new(subj), pos, endpos))
}

// ---------------------------------------------------------------------------
// Pattern methods
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MatchMode {
    Match,
    FullMatch,
    Search,
}

/// `Pattern.match` / `Pattern.fullmatch` / `Pattern.search`.
pub(super) fn pattern_match(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    mode: MatchMode,
) -> Result<Value> {
    let name = match mode {
        MatchMode::Match => "match",
        MatchMode::FullMatch => "fullmatch",
        MatchMode::Search => "search",
    };
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, name)?;
    let mut scan = scan_args(interp, &pat, name, rest)?;
    match_once(&mut scan, this, mode)
}

/// One match attempt of `mode` on a fresh matcher state.
pub(super) fn match_once(scan: &mut Scan, pattern: &Value, mode: MatchMode) -> Result<Value> {
    let Some(start) = scan.start else {
        return Ok(Value::none());
    };
    let found = match mode {
        MatchMode::Match => scan.run_match(start, false),
        MatchMode::FullMatch => scan.run_match(start, true),
        MatchMode::Search => scan.run_search(start),
    };
    match found {
        Some(found) => scan.new_match(pattern, found),
        None => Ok(Value::none()),
    }
}

/// `Pattern.findall(string, pos=0, endpos=sys.maxsize)`.
pub(super) fn pattern_findall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, "findall")?;
    let mut scan = scan_args(interp, &pat, "findall", rest)?;
    let groups = pat.groups;
    let mut items = Vec::new();
    while let Some((from, to)) = scan.step(true) {
        let item = match groups {
            0 => scan.subj.slice(from, to),
            1 => scan.group_slice(1, true),
            _ => Value::tuple((1..=groups).map(|i| scan.group_slice(i, true)).collect()),
        };
        items.push(item);
    }
    Ok(Value::list(items))
}

/// `Pattern.split(string, maxsplit=0)`.
pub(super) fn pattern_split(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, "split")?;
    let slots = parse_args("split", &["string", "maxsplit"], 1, rest)?;
    let maxsplit = opt_ssize(interp, &slots[1], 0)?;
    let subj = Rc::new(Subject::new(interp, &pat, &required(&slots[0]))?);
    split_impl(&pat, subj, maxsplit)
}

pub(super) fn split_impl(
    pat: &Rc<PatternData>,
    subj: Rc<Subject>,
    maxsplit: isize,
) -> Result<Value> {
    let mut scan = Scan::new(Rc::clone(pat), subj, 0, isize::MAX);
    let mut items = Vec::new();
    let mut n: isize = 0;
    let mut last = scan.start.unwrap_or(0);
    while maxsplit == 0 || n < maxsplit {
        let Some((from, to)) = scan.step(true) else {
            break;
        };
        // The segment before this match, then the groups (if any).
        items.push(scan.subj.slice(last, from));
        for index in 1..=pat.groups {
            items.push(scan.group_slice(index, false));
        }
        n += 1;
        last = to;
    }
    // The segment following the last match (even if empty).
    items.push(scan.subj.slice(last, scan.end));
    Ok(Value::list(items))
}

/// `Pattern.sub(repl, string, count=0)` / `Pattern.subn(...)`.
pub(super) fn pattern_sub(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    subn: bool,
) -> Result<Value> {
    let name = if subn { "subn" } else { "sub" };
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, name)?;
    let slots = parse_args(name, &["repl", "string", "count"], 2, rest)?;
    let count = opt_ssize(interp, &slots[2], 0)?;
    sub_impl(
        interp,
        this,
        &pat,
        &required(&slots[0]),
        &required(&slots[1]),
        count,
        subn,
    )
}

/// `pattern_subx`.
pub(super) fn sub_impl(
    interp: &mut Interpreter,
    pattern: &Value,
    pat: &Rc<PatternData>,
    repl: &Value,
    string: &Value,
    count: isize,
    subn: bool,
) -> Result<Value> {
    let filter = template::filter_for(interp, pattern, pat, repl)?;
    let subj = Rc::new(Subject::new(interp, pat, string)?);
    let mut scan = Scan::new(Rc::clone(pat), Rc::clone(&subj), 0, isize::MAX);
    let mut out = template::Joiner::new(subj.is_bytes, subj.units().len());
    let mut n: isize = 0;
    let mut i = scan.start.unwrap_or(0);
    while count == 0 || n < count {
        let Some((from, to)) = scan.step(true) else {
            break;
        };
        if i < from {
            // The segment before this match.
            out.slice(&subj, i, from);
        }
        match &filter {
            Filter::Literal(literal) => out.value(interp, literal)?,
            Filter::Template(compiled) => {
                let found = (from, to);
                template::expand_into(interp, compiled, &subj, &mut out, |index| {
                    if index == 0 {
                        Some(found)
                    } else {
                        scan.group_units(index).filter(|(a, b)| a <= b)
                    }
                })?;
            }
            Filter::Callable(callable) => {
                let m = scan.new_match(pattern, (from, to))?;
                let item = call(interp, callable.clone(), &[m])?;
                out.value(interp, &item)?;
            }
        }
        i = to;
        n += 1;
    }
    let result = if n == 0 && subj.exact {
        // Nothing replaced: the lone slice is the string itself.
        string.clone()
    } else {
        // The segment following the last match.
        if i < scan.end {
            out.slice(&subj, i, scan.end);
        }
        out.finish()?
    };
    if subn {
        return Ok(Value::tuple(vec![result, Value::int(n as i64)]));
    }
    Ok(result)
}

/// The state of a scanner object (`_sre.SRE_Scanner`).
struct ScannerData {
    pattern: Value,
    scan: RefCell<Scan>,
}

/// `Pattern.scanner(string, pos=0, endpos=sys.maxsize)`.
pub(super) fn pattern_scanner(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, "scanner")?;
    let scan = scan_args(interp, &pat, "scanner", rest)?;
    new_scanner(this, scan)
}

fn new_scanner(pattern: &Value, scan: Scan) -> Result<Value> {
    let state = api::state()?;
    let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(&state.scanner_class),
        attrs: pyrust_core::InstanceAttrs::new(),
    })));
    set_native_state(
        &instance,
        Rc::new(ScannerData {
            pattern: pattern.clone(),
            scan: RefCell::new(scan),
        }),
    )?;
    Ok(instance)
}

fn scanner_self(value: &Value, method: &str) -> Result<Rc<ScannerData>> {
    if matches!(value.kind(), ValueKind::PyInstance(_))
        && let Ok(data) = with_native_state::<Rc<ScannerData>, _>(value, SCANNER_TP_NAME, |data| {
            Ok(Rc::clone(data))
        })
    {
        return Ok(data);
    }
    Err(descriptor_error(method, SCANNER_TP_NAME, value))
}

/// `SRE_Scanner.match()` / `SRE_Scanner.search()`.
pub(super) fn scanner_step(args: &[ExpandedCallArg], search: bool) -> Result<Value> {
    let name = if search { "search" } else { "match" };
    let (this, rest) = receiver(args)?;
    if !rest.is_empty() {
        return Err(type_error(format!("{name}() takes no arguments")));
    }
    let data = scanner_self(this, name)?;
    let Ok(mut scan) = data.scan.try_borrow_mut() else {
        return Err(PyError::named(
            "ValueError",
            "regular expression scanner already executing".to_string(),
        ));
    };
    match scan.step(search) {
        Some(found) => scan.new_match(&data.pattern, found),
        None => Ok(Value::none()),
    }
}

/// `SRE_Scanner.pattern`.
pub(super) fn scanner_pattern(this: &Value) -> Result<Value> {
    Ok(scanner_self(this, "pattern")?.pattern.clone())
}

/// The state of a `finditer` iterator: the scanner whose `search` CPython's
/// `callable_iterator` calls until it returns `None`.
struct FindIter {
    pattern: Value,
    scan: Scan,
}

fn advance_finditer(
    _interp: &mut Interpreter,
    state: &Rc<RefCell<Box<dyn std::any::Any>>>,
) -> Result<Option<Value>> {
    let mut state = state.try_borrow_mut().map_err(|_| {
        PyError::named(
            "ValueError",
            "regular expression scanner already executing".to_string(),
        )
    })?;
    let Some(iter) = state.downcast_mut::<FindIter>() else {
        return Ok(None);
    };
    match iter.scan.step(true) {
        Some(found) => iter.scan.new_match(&iter.pattern, found).map(Some),
        None => Ok(None),
    }
}

/// `Pattern.finditer(string, pos=0, endpos=sys.maxsize)`:
/// `iter(self.scanner(...).search, None)`, as one lazy iterator that steps
/// the scanner directly.
pub(super) fn pattern_finditer(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, "finditer")?;
    let scan = scan_args(interp, &pat, "finditer", rest)?;
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(FindIter {
            pattern: this.clone(),
            scan,
        }),
        advance_finditer,
        "callable_iterator",
        "callable_iterator",
        None,
    ))))
}

/// A `Pattern` attribute: `pattern`, `flags`, `groups` or `groupindex`.
pub(super) fn pattern_attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    let pat = pattern_self(this, name)?;
    Ok(match name {
        "pattern" => pat.pattern.clone(),
        "flags" => Value::int(i64::from(pat.flags)),
        "groups" => Value::int(pat.groups as i64),
        _ => {
            let dict = Value::dict(PyDict::default());
            for (name, &index) in &pat.groupindex {
                dict.dict_insert(PyKey::str_from(name), Value::int(i64::from(index)))?;
            }
            let types = interp.load_module("types")?;
            let proxy = interp.get_attr(&types, "MappingProxyType")?;
            call(interp, proxy, &[dict])?
        }
    })
}

/// `pattern_repr`.
pub(super) fn pattern_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    use super::parser::{
        SRE_FLAG_ASCII, SRE_FLAG_DEBUG, SRE_FLAG_DOTALL, SRE_FLAG_IGNORECASE, SRE_FLAG_LOCALE,
        SRE_FLAG_MULTILINE, SRE_FLAG_TEMPLATE, SRE_FLAG_UNICODE, SRE_FLAG_VERBOSE,
    };
    const FLAG_NAMES: [(&str, u32); 9] = [
        ("re.TEMPLATE", SRE_FLAG_TEMPLATE),
        ("re.IGNORECASE", SRE_FLAG_IGNORECASE),
        ("re.LOCALE", SRE_FLAG_LOCALE),
        ("re.MULTILINE", SRE_FLAG_MULTILINE),
        ("re.DOTALL", SRE_FLAG_DOTALL),
        ("re.UNICODE", SRE_FLAG_UNICODE),
        ("re.VERBOSE", SRE_FLAG_VERBOSE),
        ("re.DEBUG", SRE_FLAG_DEBUG),
        ("re.ASCII", SRE_FLAG_ASCII),
    ];
    let (this, _) = receiver(args)?;
    let pat = pattern_self(this, "__repr__")?;
    let mut flags = pat.flags;
    // Omit re.UNICODE for valid string patterns.
    if pat.kind == PatternKind::Str
        && flags & (SRE_FLAG_LOCALE | SRE_FLAG_UNICODE | SRE_FLAG_ASCII) == SRE_FLAG_UNICODE
    {
        flags &= !SRE_FLAG_UNICODE;
    }
    let mut items: Vec<String> = Vec::new();
    for (name, value) in FLAG_NAMES {
        if flags & value != 0 {
            items.push(name.to_string());
            flags &= !value;
        }
    }
    if flags != 0 {
        items.push(format!("0x{flags:x}"));
    }
    // `%.200R`: at most 200 characters of the repr.
    let repr = crate::interpreter::render_value_repr(interp, &pat.pattern)?;
    let cut = pyrust_core::str_codepoint_offset(&repr, 200);
    let repr = &repr[..cut];
    Ok(Value::string(if items.is_empty() {
        format!("re.compile({repr})")
    } else {
        format!("re.compile({repr}, {})", items.join("|"))
    }))
}

/// `pattern_richcompare` for `==` / `!=`.
pub(super) fn pattern_eq(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    negate: bool,
) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, if negate { "__ne__" } else { "__eq__" })?;
    let Some(other) = rest.first().map(|arg| &arg.value) else {
        return Err(type_error("expected 1 argument, got 0"));
    };
    let Some(other_pat) = pattern_data(other) else {
        return Ok(Value::not_implemented());
    };
    let equal = if this.is_identical_to(other) {
        true
    } else if pat.flags != other_pat.flags
        || pat.kind != other_pat.kind
        || pat.kind == PatternKind::Either
    {
        false
    } else {
        let eq = interp.eval_binary(
            pat.pattern.clone(),
            crate::ast::BinaryOp::Eq,
            other_pat.pattern.clone(),
        )?;
        interp.truthy_value(&eq)?
    };
    Ok(Value::bool_(equal != negate))
}

/// `pattern_hash`.
pub(super) fn pattern_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let pat = pattern_self(this, "__hash__")?;
    let key = Value::tuple(vec![
        pat.pattern.clone(),
        Value::int(i64::from(pat.flags)),
        Value::bool_(pat.kind == PatternKind::Bytes),
    ]);
    call(interp, Value::builtin_function("hash"), &[key])
}

/// `__copy__` / `__deepcopy__` of patterns and matches: the object itself.
pub(super) fn copy_self(args: &[ExpandedCallArg], method: &str) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let tp_name = if pattern_data(this).is_some() {
        "Pattern"
    } else {
        "Match"
    };
    copy_arity(tp_name, method, rest)?;
    Ok(this.clone())
}

/// `__reduce_ex__` of patterns and matches.  Neither type has a state to
/// reduce, so `object.__reduce_ex__` refuses protocol 2 and later with
/// `cannot pickle 're.<Type>' object`; the legacy protocols fall back to
/// `copyreg._reconstructor`.  (`pickle.dumps(pattern)` never gets here: a
/// `Pattern` has a `copyreg` entry that wins over `__reduce_ex__`.)
pub(super) fn reduce_ex(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let tp_name = if pattern_data(this).is_some() {
        "Pattern"
    } else {
        "Match"
    };
    if rest.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error(
            "object.__reduce_ex__() takes no keyword arguments".to_string(),
        ));
    }
    if rest.len() != 1 {
        return Err(type_error(format!(
            "{tp_name}.__reduce_ex__() takes exactly one argument ({} given)",
            rest.len()
        )));
    }
    let overflow = || {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C int".to_string(),
        )
    };
    let protocol =
        interp.value_to_isize(&rest[0].value, "Python int too large to convert to C int")?;
    let protocol = i32::try_from(protocol).map_err(|_| overflow())?;
    if protocol >= 2 {
        return Err(type_error(format!("cannot pickle 're.{tp_name}' object")));
    }
    interp.eval_object_reduce(this, Some(protocol))
}

/// `__class_getitem__`: `types.GenericAlias(cls, item)`.
pub(super) fn class_getitem(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    tp_name: &str,
) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    if rest.len() != 1 || rest[0].name.is_some() {
        return Err(type_error(format!(
            "{tp_name}.__class_getitem__() takes exactly one argument ({} given)",
            rest.len()
        )));
    }
    let types = interp.load_module("types")?;
    let alias = interp.get_attr(&types, "GenericAlias")?;
    call(interp, alias, &[cls.clone(), rest[0].value.clone()])
}

// ---------------------------------------------------------------------------
// Match objects
// ---------------------------------------------------------------------------

/// The spans of a match: the whole match and a few groups fit inline.
type Regs = SmallVec<[(isize, isize); 4]>;

/// The state of a `re.Match` object.
pub(super) struct MatchData {
    pattern: Value,
    pub(super) pat: Rc<PatternData>,
    pub(super) subj: Rc<Subject>,
    pos: usize,
    endpos: usize,
    /// `mark`: the character span of every group, `(-1, -1)` when unmatched.
    regs: Regs,
    /// The unit spans, when they differ from the character spans.
    uregs: Option<Vec<(usize, usize)>>,
    lastindex: i32,
    regs_value: RefCell<Option<Value>>,
}

impl MatchData {
    /// The unit span of group `index` when it matched.
    pub(super) fn units(&self, index: usize) -> Option<(usize, usize)> {
        let (from, to) = *self.regs.get(index)?;
        if from < 0 {
            return None;
        }
        Some(match &self.uregs {
            Some(uregs) => uregs[index],
            None => (from as usize, to as usize),
        })
    }

    /// `match_getslice_by_index(self, index, def)`.
    fn slice(&self, index: usize, default: &Value) -> Value {
        match self.units(index) {
            Some((from, to)) => self.subj.slice(from, to),
            None => default.clone(),
        }
    }
}

pub(super) fn match_data(value: &Value) -> Option<Rc<MatchData>> {
    if !matches!(value.kind(), ValueKind::PyInstance(_)) {
        return None;
    }
    with_native_state::<Rc<MatchData>, _>(value, MATCH_TP_NAME, |data| Ok(Rc::clone(data))).ok()
}

fn match_self(value: &Value, method: &str) -> Result<Rc<MatchData>> {
    match_data(value).ok_or_else(|| descriptor_error(method, MATCH_TP_NAME, value))
}

/// `match_getindex`.
fn match_index(interp: &mut Interpreter, data: &MatchData, index: &Value) -> Result<usize> {
    let no_such_group = || index_error("no such group");
    let groups = data.regs.len() as i64;
    let number = match index.kind() {
        ValueKind::Int(i) => Some(i),
        ValueKind::Bool(b) => Some(i64::from(b)),
        ValueKind::Str(name) => {
            return data
                .pat
                .groupindex
                .get(name)
                .map(|&i| i as usize)
                .ok_or_else(no_such_group);
        }
        ValueKind::BigInt(_) => return Err(no_such_group()),
        _ => None,
    };
    let number = match number {
        Some(number) => number,
        None => {
            // A `str` subclass names a group; anything with `__index__` is a
            // number; everything else is looked up in `groupindex`.
            if let Some(name) = builtin_data_backing(index).filter(Value::is_str) {
                return match name.as_str().and_then(|n| data.pat.groupindex.get(n)) {
                    Some(&i) => Ok(i as usize),
                    None => Err(no_such_group()),
                };
            }
            match PyIndex::try_from_value_with_interp(interp, index, "", "") {
                Ok(number) => number.as_i64().unwrap_or(-1),
                Err(_) => {
                    // `PyDict_GetItemWithError`: an unhashable key raises.
                    call(
                        interp,
                        Value::builtin_function("hash"),
                        std::slice::from_ref(index),
                    )?;
                    return Err(no_such_group());
                }
            }
        }
    };
    if number < 0 || number >= groups {
        return Err(no_such_group());
    }
    Ok(number as usize)
}

/// `Match.group(*args)`.
pub(super) fn match_group(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let data = match_self(this, "group")?;
    if rest.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error("Match.group() takes no keyword arguments"));
    }
    let none = Value::none();
    match rest {
        [] => Ok(data.slice(0, &none)),
        [one] => {
            let index = match_index(interp, &data, &one.value)?;
            Ok(data.slice(index, &none))
        }
        many => {
            let mut items = Vec::with_capacity(many.len());
            for arg in many {
                let index = match_index(interp, &data, &arg.value)?;
                items.push(data.slice(index, &none));
            }
            Ok(Value::tuple(items))
        }
    }
}

/// `Match.__getitem__(group)`.
pub(super) fn match_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let data = match_self(this, "__getitem__")?;
    let [item] = rest else {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    };
    let index = match_index(interp, &data, &item.value)?;
    Ok(data.slice(index, &Value::none()))
}

/// `Match.groups(default=None)`.
pub(super) fn match_groups(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let data = match_self(this, "groups")?;
    let slots = parse_args("groups", &["default"], 0, rest)?;
    let default = required(&slots[0]);
    Ok(Value::tuple(
        (1..data.regs.len())
            .map(|index| data.slice(index, &default))
            .collect(),
    ))
}

/// `Match.groupdict(default=None)`.
pub(super) fn match_groupdict(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let data = match_self(this, "groupdict")?;
    let slots = parse_args("groupdict", &["default"], 0, rest)?;
    let default = required(&slots[0]);
    let dict = Value::dict(PyDict::default());
    for (name, &index) in &data.pat.groupindex {
        dict.dict_insert(PyKey::str_from(name), data.slice(index as usize, &default))?;
    }
    Ok(dict)
}

#[derive(Clone, Copy)]
pub(super) enum SpanPart {
    Start,
    End,
    Span,
}

/// `Match.start(group=0)` / `Match.end(group=0)` / `Match.span(group=0)`.
pub(super) fn match_span(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    part: SpanPart,
) -> Result<Value> {
    let name = match part {
        SpanPart::Start => "start",
        SpanPart::End => "end",
        SpanPart::Span => "span",
    };
    let (this, rest) = receiver(args)?;
    let data = match_self(this, name)?;
    if rest.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error(format!(
            "Match.{name}() takes no keyword arguments"
        )));
    }
    let index = match rest {
        [] => 0,
        [group] => match_index(interp, &data, &group.value)?,
        _ => {
            return Err(type_error(format!(
                "{name} expected at most 1 argument, got {}",
                rest.len()
            )));
        }
    };
    let (from, to) = data.regs[index];
    Ok(match part {
        SpanPart::Start => Value::int(from as i64),
        SpanPart::End => Value::int(to as i64),
        SpanPart::Span => Value::tuple(vec![Value::int(from as i64), Value::int(to as i64)]),
    })
}

/// `Match.expand(template)`.
pub(super) fn match_expand(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let data = match_self(this, "expand")?;
    let slots = parse_args("expand", &["template"], 1, rest)?;
    let repl = required(&slots[0]);
    let compiled = template::compile(interp, &data.pat, &repl)?;
    let mut out = template::Joiner::new(compiled.is_bytes, 0);
    template::expand_into(interp, &compiled, &data.subj, &mut out, |index| {
        data.units(index)
    })?;
    out.finish()
}

/// A `Match` attribute.
pub(super) fn match_attr(this: &Value, name: &str) -> Result<Value> {
    let data = match_self(this, name)?;
    Ok(match name {
        "string" => data.subj.original.clone(),
        "re" => data.pattern.clone(),
        "pos" => Value::int(data.pos as i64),
        "endpos" => Value::int(data.endpos as i64),
        "lastindex" => {
            if data.lastindex >= 0 {
                Value::int(i64::from(data.lastindex))
            } else {
                Value::none()
            }
        }
        "lastgroup" => {
            let name = usize::try_from(data.lastindex)
                .ok()
                .and_then(|index| data.pat.indexgroup.get(index))
                .and_then(Option::as_ref);
            match name {
                Some(name) => Value::string(name),
                None => Value::none(),
            }
        }
        _ => {
            // `regs`: built once.
            if let Some(regs) = data.regs_value.borrow().as_ref() {
                return Ok(regs.clone());
            }
            let regs = Value::tuple(
                data.regs
                    .iter()
                    .map(|&(from, to)| {
                        Value::tuple(vec![Value::int(from as i64), Value::int(to as i64)])
                    })
                    .collect(),
            );
            *data.regs_value.borrow_mut() = Some(regs.clone());
            regs
        }
    })
}

/// `match_repr`.
pub(super) fn match_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let data = match_self(this, "__repr__")?;
    let group0 = data.slice(0, &Value::none());
    let repr = crate::interpreter::render_value_repr(interp, &group0)?;
    let (from, to) = data.regs[0];
    Ok(Value::string(format!(
        "<re.Match object; span=({from}, {to}), match={repr}>"
    )))
}
