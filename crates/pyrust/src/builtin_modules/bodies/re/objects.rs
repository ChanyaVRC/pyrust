//! `re.Pattern`, `re.Match` and the scanner object: the `_sre` object layer
//! (`Modules/_sre/sre.c`) on top of the native matcher.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_core::{InlineNativeStateOps, InlineOpsCell, InlineOpsStateRc};
use smallvec::SmallVec;

use super::api::{self, index_error, type_error};
use super::compiler::Program;
use super::template::{self, Filter};
use super::vm::{Bytes, Exec, Machine, Text, Utf8};
use crate::builtin_modules::bz2::support::call;
use crate::builtin_modules::macros::native_state::try_with_native_state;
use crate::builtin_modules::threading::args::{parse_optional, receiver};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike, PyIndex};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, ProviderIterator, builtin_data_backing, value_type_name_str,
};
use crate::value::{PyClass, PyDict, PyKey, Value, ValueKind};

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
    /// The `re.Match` class from the module generation that compiled this pattern.
    match_class: Option<Rc<RefCell<PyClass>>>,
    /// The `_sre.SRE_Scanner` class from the same module generation.
    scanner_class: Option<Rc<RefCell<PyClass>>>,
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
            match_class: None,
            scanner_class: None,
        }
    }

    #[inline]
    fn match_class(&self) -> Result<Rc<RefCell<PyClass>>> {
        match &self.match_class {
            Some(class) => Ok(Rc::clone(class)),
            None => Ok(Rc::clone(&api::state()?.match_class)),
        }
    }

    #[inline]
    fn scanner_class(&self) -> Result<Rc<RefCell<PyClass>>> {
        match &self.scanner_class {
            Some(class) => Ok(Rc::clone(class)),
            None => Ok(Rc::clone(&api::state()?.scanner_class)),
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
#[inline]
pub(super) fn pattern_data(value: &Value) -> Option<Rc<PatternData>> {
    let inst_rc = value.as_py_instance_rc()?;
    let inst = inst_rc.borrow();
    let state = inst.attrs.native_state_inline()?;
    let borrow = state.try_borrow().ok()?;
    borrow.downcast_ref::<Rc<PatternData>>().map(Rc::clone)
}

fn pattern_self(value: &Value, method: &str) -> Result<Rc<PatternData>> {
    pattern_data(value).ok_or_else(|| descriptor_error(method, PATTERN_TP_NAME, value))
}

static MATCH_FAST_METHODS_INSTALLED: std::sync::Once = std::sync::Once::new();

#[inline]
fn ensure_match_fast_methods_installed() {
    MATCH_FAST_METHODS_INSTALLED.call_once(|| {
        use crate::interpreter::DirectNativeMethod;
        DirectNativeMethod::install_fast_method("re.Match.span", match_span_fast);
        DirectNativeMethod::install_fast_method("re.Match.start", match_start_fast);
        DirectNativeMethod::install_fast_method("re.Match.end", match_end_fast);
        DirectNativeMethod::install_fast_method("re.Match.group", match_group_fast);
        DirectNativeMethod::install_fast_method("re.Pattern.search", pattern_search_fast);
        DirectNativeMethod::install_fast_method("re.Pattern.match", pattern_match_fast);
        DirectNativeMethod::install_fast_method("re.Pattern.fullmatch", pattern_fullmatch_fast);
        DirectNativeMethod::install_fast_method("re.Pattern.finditer", pattern_finditer_fast);
    });
}

/// Wrap compiled pattern state in a new `re.Pattern` instance, returning both
/// the Python instance and its shared `Rc<PatternData>`.
pub(crate) fn new_pattern_with_data(mut data: PatternData) -> Result<(Value, Rc<PatternData>)> {
    ensure_match_fast_methods_installed();
    let state = api::state()?;
    data.match_class = Some(Rc::clone(&state.match_class));
    data.scanner_class = Some(Rc::clone(&state.scanner_class));
    let data = Rc::new(data);
    let payload: Rc<RefCell<dyn std::any::Any>> = Rc::new(RefCell::new(Rc::clone(&data)));
    let instance = Value::py_instance_native_state_inline(Rc::clone(&state.pattern_class), payload);
    Ok((instance, data))
}

/// Wrap compiled pattern state in a new `re.Pattern` instance.
pub(crate) fn new_pattern(data: PatternData) -> Result<Value> {
    Ok(new_pattern_with_data(data)?.0)
}

// ---------------------------------------------------------------------------
// Subjects
// ---------------------------------------------------------------------------

/// Sentinel `endpos` value meaning "clamped to the full subject character
/// length", so non-ASCII matches avoid an eager `str_codepoint_len()` scan
/// unless `Match.endpos` is actually read.
const ENDPOS_FULL: usize = usize::MAX;

/// A string being matched (`state_init` / `getstring`).
#[derive(Clone)]
pub(super) struct Subject {
    /// The object passed by the caller (`Match.string`).
    pub(super) original: Value,
    /// Backing exact `str` or `bytes` when `original` is a `str` subclass or
    /// non-`bytes` bytes-like object (`Value::unset()` when `original` is exact).
    backing: Value,
    pub(super) is_bytes: bool,
    /// A non-ASCII `str`: positions are UTF-8 byte offsets.
    pub(super) wide: bool,
    /// Length in UTF-8 bytes (or raw bytes for `bytes` subjects).
    byte_len: usize,
}

impl Subject {
    pub(super) fn new(
        interp: &mut Interpreter,
        pat: &PatternData,
        string: &Value,
    ) -> Result<Subject> {
        match string.kind() {
            ValueKind::Str(text) => {
                if pat.kind == PatternKind::Bytes {
                    return Err(type_error(
                        "cannot use a bytes pattern on a string-like object",
                    ));
                }
                let wide = !string.str_is_ascii();
                let byte_len = text.len();
                return Ok(Subject {
                    original: string.clone(),
                    backing: Value::unset(),
                    is_bytes: false,
                    wide,
                    byte_len,
                });
            }
            ValueKind::Bytes(bytes) => {
                if pat.kind == PatternKind::Str {
                    return Err(type_error(
                        "cannot use a string pattern on a bytes-like object",
                    ));
                }
                let byte_len = bytes.len();
                return Ok(Subject {
                    original: string.clone(),
                    backing: Value::unset(),
                    is_bytes: true,
                    wide: false,
                    byte_len,
                });
            }
            _ => {}
        }
        let (data, is_bytes) =
            if let Some(backing) = builtin_data_backing(string).filter(Value::is_str) {
                (backing, false)
            } else {
                match PyBytesLike::try_from_value_with_interp(interp, string, "", "") {
                    Ok(buffer) => (Value::bytes(buffer.into_vec()), true),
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
        let (wide, byte_len) = if is_bytes {
            let len = match data.kind() {
                ValueKind::Bytes(bytes) => bytes.len(),
                _ => 0,
            };
            (false, len)
        } else {
            let len = match data.kind() {
                ValueKind::Str(text) => text.len(),
                _ => 0,
            };
            (!data.str_is_ascii(), len)
        };
        Ok(Subject {
            original: string.clone(),
            backing: data,
            is_bytes,
            wide,
            byte_len,
        })
    }

    /// Fast exact-`str`/`bytes` `Subject` constructor without interpreter
    /// dispatch. Returns `None` when `string` requires buffer protocol,
    /// `str`-subclass unwrapping, or raises a `TypeError`.
    #[inline]
    fn try_new_exact(pat: &PatternData, string: &Value) -> Option<Subject> {
        match string.kind() {
            ValueKind::Str(text) if pat.kind != PatternKind::Bytes => Some(Subject {
                original: string.clone(),
                backing: Value::unset(),
                is_bytes: false,
                wide: !string.str_is_ascii(),
                byte_len: text.len(),
            }),
            ValueKind::Bytes(bytes) if pat.kind != PatternKind::Str => Some(Subject {
                original: string.clone(),
                backing: Value::unset(),
                is_bytes: true,
                wide: false,
                byte_len: bytes.len(),
            }),
            _ => None,
        }
    }

    #[inline]
    fn data(&self) -> &Value {
        if self.backing.is_unset() {
            &self.original
        } else {
            &self.backing
        }
    }

    #[inline]
    fn exact(&self) -> bool {
        self.backing.is_unset()
    }

    /// Length of the subject in characters (computed lazily for non-ASCII `str`).
    #[inline]
    fn char_len(&self) -> usize {
        if !self.wide {
            self.byte_len
        } else {
            self.data().str_codepoint_len()
        }
    }

    /// The UTF-8 text or the bytes of the subject.
    #[inline]
    pub(super) fn units(&self) -> &[u8] {
        match self.data().kind() {
            ValueKind::Bytes(bytes) => bytes.as_slice(),
            ValueKind::Str(text) => text.as_bytes(),
            _ => &[],
        }
    }

    /// The unit offset of character index `index` (`index <= char_len`).
    fn unit_of(&self, index: usize, char_len: usize) -> usize {
        if !self.wide || index == 0 {
            index
        } else if index >= char_len {
            self.byte_len
        } else {
            self.data().str_codepoint_byte_offset(index)
        }
    }

    /// `getslice`: the characters between two unit offsets.
    #[inline]
    pub(super) fn slice(&self, from: usize, to: usize) -> Value {
        match self.data().kind() {
            ValueKind::Str(text) => {
                if self.exact() && from == 0 && to == text.len() {
                    return self.original.clone();
                }
                Value::string(&text[from..to])
            }
            ValueKind::Bytes(bytes) => {
                if self.exact() && from == 0 && to == bytes.len() {
                    return self.original.clone();
                }
                Value::bytes(bytes[from..to].to_vec())
            }
            _ => Value::string(""),
        }
    }

    pub(super) fn text(&self, from: usize, to: usize) -> &[u8] {
        &self.units()[from..to]
    }

    /// The text between two unit offsets of a `str` subject.
    pub(super) fn str_slice(&self, from: usize, to: usize) -> &str {
        match self.data().as_str() {
            Some(text) => &text[from..to],
            None => "",
        }
    }
}

/// Number of codepoints in a UTF-8/CESU-8 string slice.
#[inline]
fn count_str_chars(text: &str) -> usize {
    if text.len() < 16 {
        text.as_bytes()
            .iter()
            .filter(|&&b| b & 0xC0 != 0x80)
            .count()
    } else {
        pyrust_core::str_codepoint_count(text)
    }
}

/// Resolve `(pos, endpos)` character bounds into `(pos_chars, endpos_stored,
/// start_unit, end_unit)` without eagerly scanning non-ASCII strings when
/// `pos <= 0` and `endpos >= byte_len` (or `endpos <= 0`).
#[inline]
fn resolve_bounds(subj: &Subject, pos: isize, endpos: isize) -> (usize, usize, usize, usize) {
    if !subj.wide {
        let length = subj.byte_len as isize;
        let pos = pos.clamp(0, length) as usize;
        let endpos = endpos.clamp(0, length) as usize;
        return (pos, endpos, pos, endpos);
    }
    if pos <= 0 {
        if endpos >= subj.byte_len as isize {
            return (0, ENDPOS_FULL, 0, subj.byte_len);
        }
        if endpos <= 0 {
            return (0, 0, 0, 0);
        }
    }
    let char_len = subj.char_len();
    let length = char_len as isize;
    let pos = pos.clamp(0, length) as usize;
    let endpos = endpos.clamp(0, length) as usize;
    let start = subj.unit_of(pos, char_len);
    let end = subj.unit_of(endpos, char_len);
    (pos, endpos, start, end)
}

/// Return a `Machine` to `pat.pool` if there is room.
#[inline]
fn return_machine(pat: &PatternData, machine: Machine) {
    if let Ok(mut pool) = pat.pool.try_borrow_mut()
        && pool.len() < 4
    {
        pool.push(machine);
    }
}

/// Borrow a `Machine` from `pat.pool` (or allocate one) for a single match call.
struct PooledMachine<'a> {
    pat: &'a PatternData,
    machine: Option<Machine>,
}

impl<'a> PooledMachine<'a> {
    #[inline]
    fn acquire(pat: &'a PatternData) -> Self {
        let machine = pat
            .pool
            .try_borrow_mut()
            .ok()
            .and_then(|mut pool| pool.pop())
            .unwrap_or_else(|| Machine::new(&pat.prog));
        PooledMachine {
            pat,
            machine: Some(machine),
        }
    }

    #[inline]
    fn get_mut(&mut self) -> &mut Machine {
        self.machine.as_mut().expect("re: matcher state present")
    }

    #[inline]
    fn get(&self) -> &Machine {
        self.machine.as_ref().expect("re: matcher state present")
    }
}

impl Drop for PooledMachine<'_> {
    #[inline]
    fn drop(&mut self) {
        if let Some(machine) = self.machine.take() {
            return_machine(self.pat, machine);
        }
    }
}

/// Populate `(regs, uregs)` in place for a match `found` and update `anchor`
/// on wide subjects, reusing existing buffer capacity on recycled `MatchData`.
fn populate_match_regs(
    subj: &Subject,
    machine: &Machine,
    groups: usize,
    found: (usize, usize),
    anchor: &mut (usize, usize),
    regs: &mut Regs,
    uregs: &mut Option<Box<URegs>>,
) -> Result<()> {
    regs.clear();
    let needed = groups + 1;
    if regs.capacity() < needed {
        regs.reserve(needed);
    }
    if !subj.wide {
        if let Some(u) = uregs.as_mut() {
            u.clear();
        }
        regs.push((found.0 as isize, found.1 as isize));
        for index in 1..=groups {
            match machine.marks(index - 1) {
                Some((from, to)) => {
                    if from > to {
                        return Err(PyError::named(
                            "SystemError",
                            "The span of capturing group is wrong, please report a bug for the re module."
                                .to_string(),
                        ));
                    }
                    regs.push((from as isize, to as isize));
                }
                None => regs.push((-1, -1)),
            }
        }
        return Ok(());
    }
    let text = subj.data().as_str().unwrap_or("");
    let char_of = |anchor: (usize, usize), unit: usize| -> usize {
        let (anchor_unit, anchor_char) = anchor;
        if unit >= anchor_unit {
            anchor_char + count_str_chars(&text[anchor_unit..unit.min(text.len())])
        } else {
            anchor_char - count_str_chars(&text[unit..anchor_unit])
        }
    };
    let c0 = char_of(*anchor, found.0);
    *anchor = (found.0, c0);
    let c1 = char_of(*anchor, found.1);
    let uregs_buf = uregs.get_or_insert_with(|| Box::new(SmallVec::with_capacity(needed)));
    uregs_buf.clear();
    if uregs_buf.capacity() < needed {
        uregs_buf.reserve(needed);
    }
    regs.push((c0 as isize, c1 as isize));
    uregs_buf.push(found);
    for index in 1..=groups {
        match machine.marks(index - 1) {
            Some((from, to)) => {
                if from > to {
                    return Err(PyError::named(
                        "SystemError",
                        "The span of capturing group is wrong, please report a bug for the re module."
                            .to_string(),
                    ));
                }
                let cf = char_of(*anchor, from);
                let ct = char_of((from, cf), to);
                regs.push((cf as isize, ct as isize));
                uregs_buf.push((from, to));
            }
            None => {
                regs.push((-1, -1));
                uregs_buf.push((0, 0));
            }
        }
    }
    *anchor = (found.1, c1);
    Ok(())
}

/// Bounded number of reset `InlineOpsCell<MatchData>` shells parked per thread.
const POOL_MATCH_DATA_CAP: usize = 16;

/// Maximum `regs` / `uregs` capacity retained inside a parked `MatchData` so
/// large regexes never pin oversized heap buffers in `POOL_MATCH_DATA`.
const POOL_MATCH_MAX_REGS_CAP: usize = 32;

struct MatchPool {
    cells: Vec<InlineOpsStateRc>,
    dummy: Option<Rc<RefCell<dyn std::any::Any>>>,
}

// Thread-local justification:
// (a) Why `thread_local!`: Parked `InlineOpsCell<MatchData>` cells hold cleared
//     `regs`/`uregs` scratch storage with zero Python-observable references,
//     reused purely as an allocator optimization on the `re.Match` hot path.
//     `dummy` is an immutable unit sentinel folded into the same `const` TLS
//     slot to obtain an untracked pooled `PyInstance` from `POOL_INSTANCE_AUX`
//     before installing `InlineOps` with a single TLS lookup per match.
// (b) Multi-interpreter / multi-threaded impact: Interpreters on one thread
//     safely share the bounded scratch pool; each OS thread owns an independent
//     pool drained cleanly on exit.
thread_local! {
    static POOL_MATCH_DATA: RefCell<MatchPool> = const {
        RefCell::new(MatchPool {
            cells: Vec::new(),
            dummy: None,
        })
    };
}

static MATCH_DATA_OPS: InlineNativeStateOps = InlineNativeStateOps {
    is_internal_storage: false,
    copy_storage: None,
    loop_step: None,
    loop_step_next_name: None,
    loop_step_admits_class: None,
    gc_traverse: None,
    gc_clear: None,
    recycle: Some(match_data_recycle),
};

#[inline]
fn is_match_ops(ops: &'static InlineNativeStateOps) -> bool {
    std::ptr::eq(ops, &MATCH_DATA_OPS)
}

#[inline]
fn pool_match_data_take() -> (Option<InlineOpsStateRc>, Rc<RefCell<dyn std::any::Any>>) {
    POOL_MATCH_DATA
        .try_with(|pool| {
            let mut pool = pool.try_borrow_mut().ok()?;
            let dummy = Rc::clone(pool.dummy.get_or_insert_with(|| Rc::new(RefCell::new(()))));
            Some((pool.cells.pop(), dummy))
        })
        .ok()
        .flatten()
        .unwrap_or_else(|| (None, Rc::new(RefCell::new(()))))
}

#[inline(never)]
fn match_data_recycle(state: InlineOpsStateRc) {
    debug_assert!(is_match_ops(state.ops));
    debug_assert_eq!(Rc::strong_count(&state), 1);
    debug_assert_eq!(Rc::weak_count(&state), 0);
    // Clear every owned Python/Rc reference BEFORE releasing the borrow or
    // touching `POOL_MATCH_DATA` so re-entrant drops (e.g. `str` subclasses
    // with `__del__`) cannot contend on either RefCell.
    let old = {
        // SAFETY: `match_data_recycle` is only registered on private
        // `MATCH_DATA_OPS`, which is only ever paired with `MatchData`.
        let Ok(mut data) = unsafe { state.cell_unchecked::<MatchData>() }.try_borrow_mut() else {
            return;
        };
        let old_pattern = std::mem::replace(&mut data.pattern, Value::unset());
        let old_pat = data.pat.take();
        let old_orig = std::mem::replace(&mut data.subj.original, Value::unset());
        let old_back = std::mem::replace(&mut data.subj.backing, Value::unset());
        let old_regs_val = std::mem::replace(data.regs_value.get_mut(), Value::unset());
        data.subj.is_bytes = false;
        data.subj.wide = false;
        data.subj.byte_len = 0;
        data.pos = 0;
        data.endpos = 0;
        data.lastindex = -1;
        if data.regs.capacity() <= POOL_MATCH_MAX_REGS_CAP {
            data.regs.clear();
        } else {
            data.regs = SmallVec::new();
        }
        if let Some(uregs) = data.uregs.as_mut() {
            if uregs.capacity() <= POOL_MATCH_MAX_REGS_CAP {
                uregs.clear();
            } else {
                data.uregs = None;
            }
        }
        (old_pattern, old_pat, old_orig, old_back, old_regs_val)
    };
    drop(old);
    let _ = POOL_MATCH_DATA.try_with(move |pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.cells.len() < POOL_MATCH_DATA_CAP
        {
            pool.cells.push(state);
        }
    });
}

/// Allocate or recycle an `InlineOpsCell<MatchData>`, populate it in place
/// from `machine` + `found`, and wrap it in a pooled untracked `re.Match`
/// `PyInstance`.
#[inline]
#[allow(clippy::too_many_arguments)]
fn build_pooled_match(
    match_class: Rc<RefCell<PyClass>>,
    pattern: &Value,
    pat: Rc<PatternData>,
    subj: Subject,
    machine: &Machine,
    found: (usize, usize),
    anchor: &mut (usize, usize),
    pos: usize,
    endpos: usize,
) -> Result<Value> {
    let (cell_opt, dummy) = pool_match_data_take();
    let cell = cell_opt
        .unwrap_or_else(|| Rc::new(InlineOpsCell::new(&MATCH_DATA_OPS, MatchData::empty())));
    {
        // SAFETY: `cell` is always tagged with private `MATCH_DATA_OPS`
        // (`MatchData`) and uniquely owned here.
        let mut data_guard = unsafe { cell.cell_unchecked::<MatchData>() }.borrow_mut();
        let data = &mut *data_guard;
        if let Err(err) = populate_match_regs(
            &subj,
            machine,
            pat.groups,
            found,
            anchor,
            &mut data.regs,
            &mut data.uregs,
        ) {
            drop(data_guard);
            match_data_recycle(cell);
            return Err(err);
        }
        data.pattern = pattern.clone();
        data.pat = Some(pat);
        data.subj = subj;
        data.pos = pos;
        data.endpos = endpos;
        data.lastindex = machine.lastindex;
        *data.regs_value.get_mut() = Value::unset();
    }
    wrap_match(match_class, cell, dummy)
}

/// Wrap `InlineOpsCell<MatchData>` in a new `re.Match` instance using the
/// pattern's cached class, reusing a parked shell from `POOL_INSTANCE_AUX`
/// without GC-slab churn (#4159) and recycling `MatchData` on drop.
#[inline]
fn wrap_match(
    match_class: Rc<RefCell<PyClass>>,
    state: InlineOpsStateRc,
    dummy: Rc<RefCell<dyn std::any::Any>>,
) -> Result<Value> {
    let instance = Value::py_instance_native_state_inline(match_class, dummy);
    if let Some(inst) = instance.as_py_instance_rc() {
        let replaced = inst.borrow_mut().attrs.set_native_state_inline_ops(state);
        drop(replaced);
    }
    Ok(instance)
}

/// A matcher state over one subject (`SRE_STATE`).
pub(super) struct Scan {
    pub(super) pat: Rc<PatternData>,
    pub(super) subj: Subject,
    machine: Option<Machine>,
    /// `state->start` as a unit offset; `None` once a scanner is exhausted.
    start: Option<usize>,
    /// `state->end` as a unit offset.
    end: usize,
    must_advance: bool,
    /// `pos` / `endpos` in characters, as `Match.pos` / `Match.endpos` report.
    /// `ENDPOS_FULL` defers computing `subj.char_len()` for non-ASCII strings.
    pub(super) pos: usize,
    pub(super) endpos: usize,
    /// A known (unit offset, character index) pair.
    anchor: (usize, usize),
}

impl Drop for Scan {
    fn drop(&mut self) {
        if let Some(machine) = self.machine.take() {
            return_machine(&self.pat, machine);
        }
    }
}

impl Scan {
    pub(super) fn new(pat: Rc<PatternData>, subj: Subject, pos: isize, endpos: isize) -> Scan {
        let (pos, endpos, start, end) = resolve_bounds(&subj, pos, endpos);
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

    /// The unit span of group `index` (1-based) of the last match.
    fn group_units(&self, index: usize) -> Option<(usize, usize)> {
        self.machine().marks(index - 1)
    }

    /// `pattern_new_match`: a `re.Match` for the match `found`.
    pub(super) fn new_match(&mut self, pattern: &Value, found: (usize, usize)) -> Result<Value> {
        let machine = self.machine.as_ref().expect("re: matcher state present");
        let match_class = self.pat.match_class()?;
        build_pooled_match(
            match_class,
            pattern,
            Rc::clone(&self.pat),
            self.subj.clone(),
            machine,
            found,
            &mut self.anchor,
            self.pos,
            self.endpos,
        )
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

/// Parse `(string, pos=0, endpos=sys.maxsize)` with fast paths for common
/// positional call shapes and exact `parse_args` fallback for kwargs / errors.
fn parse_scan_args(
    interp: &mut Interpreter,
    pat: &PatternData,
    fname: &str,
    rest: &[ExpandedCallArg],
) -> Result<(Subject, isize, isize)> {
    match rest {
        [s] if s.name.is_none() => Ok((Subject::new(interp, pat, &s.value)?, 0, isize::MAX)),
        [s, p] if s.name.is_none() && p.name.is_none() => {
            let pos = ssize(interp, &p.value)?;
            Ok((Subject::new(interp, pat, &s.value)?, pos, isize::MAX))
        }
        [s, p, e] if s.name.is_none() && p.name.is_none() && e.name.is_none() => {
            let pos = ssize(interp, &p.value)?;
            let endpos = ssize(interp, &e.value)?;
            Ok((Subject::new(interp, pat, &s.value)?, pos, endpos))
        }
        _ => {
            let slots = parse_args(fname, &["string", "pos", "endpos"], 1, rest)?;
            let pos = opt_ssize(interp, &slots[1], 0)?;
            let endpos = opt_ssize(interp, &slots[2], isize::MAX)?;
            let subj = Subject::new(interp, pat, &required(&slots[0]))?;
            Ok((subj, pos, endpos))
        }
    }
}

/// `(string, pos=0, endpos=sys.maxsize)` bound into a matcher state.
fn scan_args(
    interp: &mut Interpreter,
    pat: Rc<PatternData>,
    fname: &str,
    rest: &[ExpandedCallArg],
) -> Result<Scan> {
    let (subj, pos, endpos) = parse_scan_args(interp, &pat, fname, rest)?;
    Ok(Scan::new(pat, subj, pos, endpos))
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

#[inline]
fn fast_ssize(value: &Value) -> Option<isize> {
    match value.kind() {
        ValueKind::Int(n) => isize::try_from(n).ok(),
        ValueKind::Bool(b) => Some(isize::from(b)),
        _ => None,
    }
}

#[inline]
fn parse_fast_scan_args(
    this: &Value,
    args: &[Value],
) -> Option<(Rc<PatternData>, Subject, isize, isize)> {
    let pat = pattern_data(this)?;
    let (string, pos, endpos) = match args {
        [s] => (s, 0isize, isize::MAX),
        [s, p] => (s, fast_ssize(p)?, isize::MAX),
        [s, p, e] => (s, fast_ssize(p)?, fast_ssize(e)?),
        _ => return None,
    };
    let subj = Subject::try_new_exact(&pat, string)?;
    Some((pat, subj, pos, endpos))
}

#[inline]
fn pattern_match_mode_fast(this: &Value, args: &[Value], mode: MatchMode) -> Result<Option<Value>> {
    let Some((pat, subj, pos, endpos)) = parse_fast_scan_args(this, args) else {
        return Ok(None);
    };
    match_once(pat, this, subj, pos, endpos, mode).map(Some)
}

fn pattern_search_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    pattern_match_mode_fast(this, args, MatchMode::Search)
}

fn pattern_match_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    pattern_match_mode_fast(this, args, MatchMode::Match)
}

fn pattern_fullmatch_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    pattern_match_mode_fast(this, args, MatchMode::FullMatch)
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
    let (subj, pos, endpos) = parse_scan_args(interp, &pat, name, rest)?;
    match_once(pat, this, subj, pos, endpos, mode)
}

/// One match attempt of `mode` without allocating `Scan` or cloning `pat` / `subj`.
pub(super) fn match_once(
    pat: Rc<PatternData>,
    pattern: &Value,
    subj: Subject,
    pos: isize,
    endpos: isize,
    mode: MatchMode,
) -> Result<Value> {
    let (pos, endpos, start, end) = resolve_bounds(&subj, pos, endpos);
    let mut pooled = PooledMachine::acquire(&pat);
    let prog = &pat.prog;
    let units = subj.units();
    let found = {
        let machine = pooled.get_mut();
        match (mode, subj.wide) {
            (MatchMode::Search, false) => Exec {
                prog,
                text: Bytes(units),
                end,
            }
            .search(machine, start, false),
            (MatchMode::Search, true) => Exec {
                prog,
                text: Utf8(units),
                end,
            }
            .search(machine, start, false),
            (MatchMode::Match, false) => Exec {
                prog,
                text: Bytes(units),
                end,
            }
            .run(machine, start, false, false)
            .map(|stop| (start, stop)),
            (MatchMode::Match, true) => Exec {
                prog,
                text: Utf8(units),
                end,
            }
            .run(machine, start, false, false)
            .map(|stop| (start, stop)),
            (MatchMode::FullMatch, false) => Exec {
                prog,
                text: Bytes(units),
                end,
            }
            .run(machine, start, true, false)
            .map(|stop| (start, stop)),
            (MatchMode::FullMatch, true) => Exec {
                prog,
                text: Utf8(units),
                end,
            }
            .run(machine, start, true, false)
            .map(|stop| (start, stop)),
        }
    };
    let Some(found) = found else {
        return Ok(Value::none());
    };
    let match_class = pat.match_class()?;
    let mut anchor = (start, pos);
    build_pooled_match(
        match_class,
        pattern,
        Rc::clone(&pat),
        subj,
        pooled.get(),
        found,
        &mut anchor,
        pos,
        endpos,
    )
}

/// Pre-decoded subject slicing view so `findall` and `split` decode
/// `Subject::data()`, `Value::kind()`, and `Subject::exact()` once per call
/// rather than on every match step and output item.
trait SubjectSlices {
    fn slice(&self, from: usize, to: usize) -> Value;
    fn empty(&self) -> Value;
}

struct StrSlices<'a> {
    text: &'a str,
    exact_orig: Option<&'a Value>,
}

impl SubjectSlices for StrSlices<'_> {
    #[inline]
    fn slice(&self, from: usize, to: usize) -> Value {
        if from == 0
            && to == self.text.len()
            && let Some(orig) = self.exact_orig
        {
            return orig.clone();
        }
        Value::string(&self.text[from..to])
    }

    #[inline]
    fn empty(&self) -> Value {
        Value::string("")
    }
}

struct BytesSlices<'a> {
    bytes: &'a [u8],
    exact_orig: Option<&'a Value>,
}

impl SubjectSlices for BytesSlices<'_> {
    #[inline]
    fn slice(&self, from: usize, to: usize) -> Value {
        if from == 0
            && to == self.bytes.len()
            && let Some(orig) = self.exact_orig
        {
            return orig.clone();
        }
        Value::bytes(self.bytes[from..to].to_vec())
    }

    #[inline]
    fn empty(&self) -> Value {
        Value::bytes(Vec::new())
    }
}

#[inline]
fn group_slice_or_empty<S: SubjectSlices>(
    machine: &Machine,
    slices: &S,
    group_zero_based: usize,
) -> Value {
    match machine.marks(group_zero_based) {
        Some((from, to)) if from <= to => slices.slice(from, to),
        _ => slices.empty(),
    }
}

fn findall_loop<T: Text, S: SubjectSlices>(
    exec: Exec<'_, T>,
    slices: S,
    machine: &mut Machine,
    mut start: usize,
    groups: usize,
) -> Value {
    let mut items = Vec::new();
    let mut must_advance = false;
    match groups {
        0 => {
            while let Some((from, to)) = exec.search(machine, start, must_advance) {
                items.push(slices.slice(from, to));
                must_advance = to == from;
                start = to;
            }
        }
        1 => {
            while let Some((from, to)) = exec.search(machine, start, must_advance) {
                items.push(group_slice_or_empty(machine, &slices, 0));
                must_advance = to == from;
                start = to;
            }
        }
        2 => {
            while let Some((from, to)) = exec.search(machine, start, must_advance) {
                let g1 = group_slice_or_empty(machine, &slices, 0);
                let g2 = group_slice_or_empty(machine, &slices, 1);
                items.push(Value::tuple_pair(g1, g2));
                must_advance = to == from;
                start = to;
            }
        }
        3 => {
            while let Some((from, to)) = exec.search(machine, start, must_advance) {
                let g1 = group_slice_or_empty(machine, &slices, 0);
                let g2 = group_slice_or_empty(machine, &slices, 1);
                let g3 = group_slice_or_empty(machine, &slices, 2);
                items.push(Value::tuple_triple(g1, g2, g3));
                must_advance = to == from;
                start = to;
            }
        }
        _ => {
            while let Some((from, to)) = exec.search(machine, start, must_advance) {
                let tuple = Value::tuple(
                    (0..groups)
                        .map(|i| group_slice_or_empty(machine, &slices, i))
                        .collect(),
                );
                items.push(tuple);
                must_advance = to == from;
                start = to;
            }
        }
    }
    Value::list(items)
}

fn findall_range(pat: &PatternData, subj: &Subject, start: usize, end: usize) -> Value {
    let mut pooled = PooledMachine::acquire(pat);
    let machine = pooled.get_mut();
    let prog = &pat.prog;
    let groups = pat.groups;
    let exact_orig = subj.exact().then_some(&subj.original);
    match subj.data().kind() {
        ValueKind::Str(text) => {
            let slices = StrSlices { text, exact_orig };
            if subj.wide {
                findall_loop(
                    Exec {
                        prog,
                        text: Utf8(text.as_bytes()),
                        end,
                    },
                    slices,
                    machine,
                    start,
                    groups,
                )
            } else {
                findall_loop(
                    Exec {
                        prog,
                        text: Bytes(text.as_bytes()),
                        end,
                    },
                    slices,
                    machine,
                    start,
                    groups,
                )
            }
        }
        ValueKind::Bytes(bytes) => {
            let bytes = bytes.as_slice();
            let slices = BytesSlices { bytes, exact_orig };
            findall_loop(
                Exec {
                    prog,
                    text: Bytes(bytes),
                    end,
                },
                slices,
                machine,
                start,
                groups,
            )
        }
        _ => Value::list(Vec::new()),
    }
}

/// `Pattern.findall(string, pos=0, endpos=sys.maxsize)`.
pub(super) fn pattern_findall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, "findall")?;
    let (subj, pos, endpos) = parse_scan_args(interp, &pat, "findall", rest)?;
    let (_, _, start, end) = resolve_bounds(&subj, pos, endpos);
    Ok(findall_range(&pat, &subj, start, end))
}

pub(super) fn findall_impl(pat: &PatternData, subj: &Subject) -> Value {
    findall_range(pat, subj, 0, subj.byte_len)
}

fn split_loop<T: Text, S: SubjectSlices>(
    exec: Exec<'_, T>,
    slices: S,
    machine: &mut Machine,
    end: usize,
    groups: usize,
    maxsplit: isize,
) -> Value {
    let mut items = Vec::new();
    let mut n: isize = 0;
    let mut start = 0;
    let mut last = 0;
    let mut must_advance = false;
    while maxsplit == 0 || n < maxsplit {
        let Some((from, to)) = exec.search(machine, start, must_advance) else {
            break;
        };
        // The segment before this match, then the groups (if any).
        items.push(slices.slice(last, from));
        for index in 0..groups {
            let group_val = match machine.marks(index) {
                Some((a, b)) if a <= b => slices.slice(a, b),
                _ => Value::none(),
            };
            items.push(group_val);
        }
        must_advance = to == from;
        start = to;
        last = to;
        n += 1;
    }
    // The segment following the last match (even if empty).
    items.push(slices.slice(last, end));
    Value::list(items)
}

/// `Pattern.split(string, maxsplit=0)`.
pub(super) fn pattern_split(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let pat = pattern_self(this, "split")?;
    let (subj, maxsplit) = match rest {
        [s] if s.name.is_none() => (Subject::new(interp, &pat, &s.value)?, 0),
        [s, m] if s.name.is_none() && m.name.is_none() => {
            let maxsplit = ssize(interp, &m.value)?;
            (Subject::new(interp, &pat, &s.value)?, maxsplit)
        }
        _ => {
            let slots = parse_args("split", &["string", "maxsplit"], 1, rest)?;
            let maxsplit = opt_ssize(interp, &slots[1], 0)?;
            (Subject::new(interp, &pat, &required(&slots[0]))?, maxsplit)
        }
    };
    Ok(split_impl(&pat, &subj, maxsplit))
}

pub(super) fn split_impl(pat: &PatternData, subj: &Subject, maxsplit: isize) -> Value {
    let mut pooled = PooledMachine::acquire(pat);
    let machine = pooled.get_mut();
    let prog = &pat.prog;
    let groups = pat.groups;
    let end = subj.byte_len;
    let exact_orig = subj.exact().then_some(&subj.original);
    match subj.data().kind() {
        ValueKind::Str(text) => {
            let slices = StrSlices { text, exact_orig };
            if subj.wide {
                split_loop(
                    Exec {
                        prog,
                        text: Utf8(text.as_bytes()),
                        end,
                    },
                    slices,
                    machine,
                    end,
                    groups,
                    maxsplit,
                )
            } else {
                split_loop(
                    Exec {
                        prog,
                        text: Bytes(text.as_bytes()),
                        end,
                    },
                    slices,
                    machine,
                    end,
                    groups,
                    maxsplit,
                )
            }
        }
        ValueKind::Bytes(bytes) => {
            let bytes = bytes.as_slice();
            let slices = BytesSlices { bytes, exact_orig };
            split_loop(
                Exec {
                    prog,
                    text: Bytes(bytes),
                    end,
                },
                slices,
                machine,
                end,
                groups,
                maxsplit,
            )
        }
        _ => Value::list(vec![Value::string("")]),
    }
}

fn sub_literal_str<T: Text>(
    exec: Exec<'_, T>,
    text: &str,
    rep: &str,
    subj: &Subject,
    machine: &mut Machine,
    count: isize,
) -> (Value, isize) {
    let first = if count >= 0 {
        exec.search(machine, 0, false)
    } else {
        None
    };
    let Some((from, to)) = first else {
        let result = if subj.exact() {
            subj.original.clone()
        } else {
            Value::string(text)
        };
        return (result, 0);
    };
    let mut out = String::with_capacity(text.len());
    if from > 0 {
        out.push_str(&text[..from]);
    }
    out.push_str(rep);
    let mut last = to;
    let mut start = to;
    let mut must_advance = to == from;
    let mut n: isize = 1;
    while count == 0 || n < count {
        let Some((from, to)) = exec.search(machine, start, must_advance) else {
            break;
        };
        if last < from {
            out.push_str(&text[last..from]);
        }
        out.push_str(rep);
        last = to;
        start = to;
        must_advance = to == from;
        n += 1;
    }
    if last < text.len() {
        out.push_str(&text[last..]);
    }
    (Value::string(out), n)
}

fn sub_literal_bytes(
    exec: Exec<'_, Bytes<'_>>,
    bytes: &[u8],
    rep: &[u8],
    subj: &Subject,
    machine: &mut Machine,
    count: isize,
) -> (Value, isize) {
    let first = if count >= 0 {
        exec.search(machine, 0, false)
    } else {
        None
    };
    let Some((from, to)) = first else {
        let result = if subj.exact() {
            subj.original.clone()
        } else {
            Value::bytes(bytes.to_vec())
        };
        return (result, 0);
    };
    let mut out = Vec::with_capacity(bytes.len());
    if from > 0 {
        out.extend_from_slice(&bytes[..from]);
    }
    out.extend_from_slice(rep);
    let mut last = to;
    let mut start = to;
    let mut must_advance = to == from;
    let mut n: isize = 1;
    while count == 0 || n < count {
        let Some((from, to)) = exec.search(machine, start, must_advance) else {
            break;
        };
        if last < from {
            out.extend_from_slice(&bytes[last..from]);
        }
        out.extend_from_slice(rep);
        last = to;
        start = to;
        must_advance = to == from;
        n += 1;
    }
    if last < bytes.len() {
        out.extend_from_slice(&bytes[last..]);
    }
    (Value::bytes(out), n)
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
    match rest {
        [repl, string] if repl.name.is_none() && string.name.is_none() => {
            sub_impl(interp, this, pat, &repl.value, &string.value, 0, subn)
        }
        [repl, string, count]
            if repl.name.is_none() && string.name.is_none() && count.name.is_none() =>
        {
            let count = ssize(interp, &count.value)?;
            sub_impl(interp, this, pat, &repl.value, &string.value, count, subn)
        }
        _ => {
            let slots = parse_args(name, &["repl", "string", "count"], 2, rest)?;
            let count = opt_ssize(interp, &slots[2], 0)?;
            sub_impl(
                interp,
                this,
                pat,
                &required(&slots[0]),
                &required(&slots[1]),
                count,
                subn,
            )
        }
    }
}

/// `pattern_subx`.
pub(super) fn sub_impl(
    interp: &mut Interpreter,
    pattern: &Value,
    pat: Rc<PatternData>,
    repl: &Value,
    string: &Value,
    count: isize,
    subn: bool,
) -> Result<Value> {
    let filter = template::filter_for(interp, pattern, &pat, repl)?;
    let subj = Subject::new(interp, &pat, string)?;
    let exact = subj.exact();
    if let Filter::Literal(literal) = &filter {
        let fast = match (subj.data().kind(), literal.kind()) {
            (ValueKind::Str(text), ValueKind::Str(rep)) => {
                let mut pooled = PooledMachine::acquire(&pat);
                let machine = pooled.get_mut();
                let prog = &pat.prog;
                let end = text.len();
                Some(if subj.wide {
                    sub_literal_str(
                        Exec {
                            prog,
                            text: Utf8(text.as_bytes()),
                            end,
                        },
                        text,
                        rep,
                        &subj,
                        machine,
                        count,
                    )
                } else {
                    sub_literal_str(
                        Exec {
                            prog,
                            text: Bytes(text.as_bytes()),
                            end,
                        },
                        text,
                        rep,
                        &subj,
                        machine,
                        count,
                    )
                })
            }
            (ValueKind::Bytes(bytes), ValueKind::Bytes(rep)) => {
                let mut pooled = PooledMachine::acquire(&pat);
                let machine = pooled.get_mut();
                let bytes = bytes.as_slice();
                Some(sub_literal_bytes(
                    Exec {
                        prog: &pat.prog,
                        text: Bytes(bytes),
                        end: bytes.len(),
                    },
                    bytes,
                    rep.as_slice(),
                    &subj,
                    machine,
                    count,
                ))
            }
            _ => None,
        };
        if let Some((result, n)) = fast {
            return Ok(if subn {
                Value::tuple_pair(result, Value::int(n as i64))
            } else {
                result
            });
        }
    }
    let mut out = template::Joiner::new(subj.is_bytes, subj.byte_len);
    let mut scan = Scan::new(pat, subj, 0, isize::MAX);
    let mut n: isize = 0;
    let mut i = scan.start.unwrap_or(0);
    while count == 0 || n < count {
        let Some((from, to)) = scan.step(true) else {
            break;
        };
        if i < from {
            // The segment before this match.
            out.slice(&scan.subj, i, from);
        }
        match &filter {
            Filter::Literal(literal) => out.value(interp, literal)?,
            Filter::Template(compiled) => {
                let found = (from, to);
                template::expand_into(interp, compiled, &scan.subj, &mut out, |index| {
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
    let result = if n == 0 && exact {
        // Nothing replaced: the lone slice is the string itself.
        string.clone()
    } else {
        // The segment following the last match.
        if i < scan.end {
            out.slice(&scan.subj, i, scan.end);
        }
        out.finish()?
    };
    if subn {
        return Ok(Value::tuple_pair(result, Value::int(n as i64)));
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
    let scan = scan_args(interp, pat, "scanner", rest)?;
    new_scanner(this, scan)
}

fn new_scanner(pattern: &Value, scan: Scan) -> Result<Value> {
    let scanner_class = scan.pat.scanner_class()?;
    let state: Rc<RefCell<dyn std::any::Any>> = Rc::new(RefCell::new(ScannerData {
        pattern: pattern.clone(),
        scan: RefCell::new(scan),
    }));
    Ok(Value::py_instance_native_state_inline(scanner_class, state))
}

#[inline]
fn with_scanner_self<R>(
    value: &Value,
    method: &str,
    f: impl FnOnce(&ScannerData) -> Result<R>,
) -> Result<R> {
    let ValueKind::PyInstance(inst_rc) = value.kind() else {
        return Err(descriptor_error(method, SCANNER_TP_NAME, value));
    };
    let inst = inst_rc.borrow();
    let Some(state) = inst.attrs.native_state_inline() else {
        return Err(descriptor_error(method, SCANNER_TP_NAME, value));
    };
    let Ok(borrow) = state.try_borrow() else {
        return Err(descriptor_error(method, SCANNER_TP_NAME, value));
    };
    let Some(data) = borrow.downcast_ref::<ScannerData>() else {
        return Err(descriptor_error(method, SCANNER_TP_NAME, value));
    };
    f(data)
}

/// `SRE_Scanner.match()` / `SRE_Scanner.search()`.
pub(super) fn scanner_step(args: &[ExpandedCallArg], search: bool) -> Result<Value> {
    let name = if search { "search" } else { "match" };
    let (this, rest) = receiver(args)?;
    if !rest.is_empty() {
        return Err(type_error(format!("{name}() takes no arguments")));
    }
    with_scanner_self(this, name, |data| {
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
    })
}

/// `SRE_Scanner.pattern`.
pub(super) fn scanner_pattern(this: &Value) -> Result<Value> {
    with_scanner_self(this, "pattern", |data| Ok(data.pattern.clone()))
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

fn pattern_finditer_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    let Some((pat, subj, pos, endpos)) = parse_fast_scan_args(this, args) else {
        return Ok(None);
    };
    Ok(Some(finditer_from_scan(
        this.clone(),
        Scan::new(pat, subj, pos, endpos),
    )))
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
    let scan = scan_args(interp, pat, "finditer", rest)?;
    Ok(finditer_from_scan(this.clone(), scan))
}

pub(super) fn finditer_impl(pattern: Value, pat: Rc<PatternData>, subj: Subject) -> Value {
    finditer_from_scan(pattern, Scan::new(pat, subj, 0, isize::MAX))
}

fn finditer_from_scan(pattern: Value, scan: Scan) -> Value {
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(FindIter { pattern, scan }),
        advance_finditer,
        "callable_iterator",
        "callable_iterator",
        None,
    )))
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
    let key = Value::tuple_triple(
        pat.pattern.clone(),
        Value::int(i64::from(pat.flags)),
        Value::bool_(pat.kind == PatternKind::Bytes),
    );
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

/// The spans of a match: the whole match and up to 7 groups fit inline (#4159, #4378).
type Regs = SmallVec<[(isize, isize); 8]>;
/// The UTF-8 unit spans of a wide match: allocated lazily only for non-ASCII `str` subjects.
type URegs = SmallVec<[(usize, usize); 4]>;

/// The state of a `re.Match` object.
pub(super) struct MatchData {
    pattern: Value,
    pub(super) pat: Option<Rc<PatternData>>,
    pub(super) subj: Subject,
    pos: usize,
    endpos: usize,
    /// `mark`: the character span of every group, `(-1, -1)` when unmatched.
    regs: Regs,
    /// The unit spans, when they differ from the character spans (`None` or empty when `!wide`).
    uregs: Option<Box<URegs>>,
    lastindex: i32,
    regs_value: RefCell<Value>,
}

impl MatchData {
    fn empty() -> Self {
        MatchData {
            pattern: Value::unset(),
            pat: None,
            subj: Subject {
                original: Value::unset(),
                backing: Value::unset(),
                is_bytes: false,
                wide: false,
                byte_len: 0,
            },
            pos: 0,
            endpos: 0,
            regs: SmallVec::new(),
            uregs: None,
            lastindex: -1,
            regs_value: RefCell::new(Value::unset()),
        }
    }

    #[inline]
    fn pat(&self) -> &Rc<PatternData> {
        self.pat.as_ref().expect("live MatchData has PatternData")
    }

    /// The unit span of group `index` when it matched.
    #[inline]
    pub(super) fn units(&self, index: usize) -> Option<(usize, usize)> {
        let (from, to) = *self.regs.get(index)?;
        if from < 0 {
            return None;
        }
        Some(if self.subj.wide {
            self.uregs.as_deref().expect("wide match has uregs")[index]
        } else {
            (from as usize, to as usize)
        })
    }

    /// `match_getslice_by_index(self, index, def)`.
    #[inline]
    fn slice(&self, index: usize, default: &Value) -> Value {
        match self.units(index) {
            Some((from, to)) => self.subj.slice(from, to),
            None => default.clone(),
        }
    }
}

/// Borrow `&MatchData` directly without cloning the native-state `Rc` or
/// performing a dynamic `Any::type_id` downcast.
/// Only use on pure-Rust paths that do not invoke Python callbacks.
#[inline]
fn with_match_data_direct<R>(value: &Value, f: impl FnOnce(&MatchData) -> R) -> Option<R> {
    let inst_rc = value.as_py_instance_rc()?;
    let inst = inst_rc.borrow();
    let state = inst.attrs.native_state_inline_ops()?;
    if !is_match_ops(state.ops) {
        return None;
    }
    // SAFETY: `is_match_ops(state.ops)` verifies private `MATCH_DATA_OPS`,
    // which is only ever paired with `MatchData`.
    let borrow = unsafe { state.cell_unchecked::<MatchData>() }
        .try_borrow()
        .ok()?;
    Some(f(&borrow))
}

/// Borrow `&MatchData` via `try_with_native_state` (dropping the `PyInstance`
/// borrow before `f` runs), safe for paths that may re-enter the interpreter.
#[inline]
fn with_match_self<R>(
    value: &Value,
    method: &str,
    f: impl FnOnce(&MatchData) -> Result<R>,
) -> Result<R> {
    try_with_native_state::<MatchData, _>(value, f)
        .unwrap_or_else(|| Err(descriptor_error(method, MATCH_TP_NAME, value)))
}

/// Fast path of `match_getindex` for exact `int` / `bool` / `str` / `BigInt`.
/// Returns `None` when `index` requires interpreter dispatch (`str` subclass,
/// `__index__`, or `hash()` check).
#[inline]
fn match_index_fast(data: &MatchData, index: &Value) -> Option<Result<usize>> {
    let groups = data.regs.len() as i64;
    let number = match index.kind() {
        ValueKind::Int(i) => i,
        ValueKind::Bool(b) => i64::from(b),
        ValueKind::Str(name) => {
            return Some(
                data.pat()
                    .groupindex
                    .get(name)
                    .map(|&i| i as usize)
                    .ok_or_else(|| index_error("no such group")),
            );
        }
        ValueKind::BigInt(_) => return Some(Err(index_error("no such group"))),
        _ => return None,
    };
    if number < 0 || number >= groups {
        Some(Err(index_error("no such group")))
    } else {
        Some(Ok(number as usize))
    }
}

/// `match_getindex`.
fn match_index(interp: &mut Interpreter, data: &MatchData, index: &Value) -> Result<usize> {
    if let Some(res) = match_index_fast(data, index) {
        return res;
    }
    let no_such_group = || index_error("no such group");
    let groups = data.regs.len() as i64;
    // A `str` subclass names a group; anything with `__index__` is a
    // number; everything else is looked up in `groupindex`.
    if let Some(name) = builtin_data_backing(index).filter(Value::is_str) {
        return match name.as_str().and_then(|n| data.pat().groupindex.get(n)) {
            Some(&i) => Ok(i as usize),
            None => Err(no_such_group()),
        };
    }
    let number = match PyIndex::try_from_value_with_interp(interp, index, "", "") {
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
    };
    if number < 0 || number >= groups {
        return Err(no_such_group());
    }
    Ok(number as usize)
}

/// Register-window direct native fast path for `Match.group(*args)` (#4162).
///
/// Handles 0, 1, or 2 positional arguments with exact `int` / `bool` / `str` /
/// `BigInt` indices directly off `&[Value]` without `ExpandedCallArg`,
/// `invoke_arg_buf`, or `call_site_lines`. Returns `Ok(None)` for `__index__`,
/// `str` subclasses, unhashable keys, `>2` args, or invalid receivers so the
/// canonical `match_group` owns every fallback diagnostic.
fn match_group_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    match args {
        [] => Ok(with_match_data_direct(this, |data| {
            data.slice(0, &Value::none())
        })),
        [one] => match with_match_data_direct(this, |data| {
            match_index_fast(data, one)
                .map(|res| res.map(|index| data.slice(index, &Value::none())))
        }) {
            Some(Some(res)) => res.map(Some),
            None | Some(None) => Ok(None),
        },
        [a, b] => match with_match_data_direct(this, |data| {
            let i0 = match match_index_fast(data, a)? {
                Ok(i) => i,
                Err(err) => return Some(Err(err)),
            };
            let i1 = match match_index_fast(data, b)? {
                Ok(i) => i,
                Err(err) => return Some(Err(err)),
            };
            let none = Value::none();
            Some(Ok(Value::tuple_pair(
                data.slice(i0, &none),
                data.slice(i1, &none),
            )))
        }) {
            Some(Some(res)) => res.map(Some),
            None | Some(None) => Ok(None),
        },
        _ => Ok(None),
    }
}

/// Register-window direct native fast path shared by `Match.{span,start,end}` (#4162).
#[inline]
fn match_span_part_fast(this: &Value, args: &[Value], part: SpanPart) -> Result<Option<Value>> {
    match args {
        [] => Ok(with_match_data_direct(this, |data| {
            span_value(data.regs[0], part)
        })),
        [group] => match with_match_data_direct(this, |data| {
            match_index_fast(data, group)
                .map(|res| res.map(|index| span_value(data.regs[index], part)))
        }) {
            Some(Some(res)) => res.map(Some),
            None | Some(None) => Ok(None),
        },
        _ => Ok(None),
    }
}

fn match_span_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    match_span_part_fast(this, args, SpanPart::Span)
}

fn match_start_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    match_span_part_fast(this, args, SpanPart::Start)
}

fn match_end_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    match_span_part_fast(this, args, SpanPart::End)
}

/// `Match.group(*args)`.
pub(super) fn match_group(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    match rest {
        [] => {
            return with_match_data_direct(this, |data| data.slice(0, &Value::none()))
                .ok_or_else(|| descriptor_error("group", MATCH_TP_NAME, this));
        }
        [one] if one.name.is_none() => {
            match with_match_data_direct(this, |data| {
                match_index_fast(data, &one.value)
                    .map(|res| res.map(|index| data.slice(index, &Value::none())))
            }) {
                Some(Some(res)) => return res,
                None => return Err(descriptor_error("group", MATCH_TP_NAME, this)),
                Some(None) => {}
            }
        }
        [a, b] if a.name.is_none() && b.name.is_none() => {
            match with_match_data_direct(this, |data| {
                let i0 = match match_index_fast(data, &a.value)? {
                    Ok(i) => i,
                    Err(err) => return Some(Err(err)),
                };
                let i1 = match match_index_fast(data, &b.value)? {
                    Ok(i) => i,
                    Err(err) => return Some(Err(err)),
                };
                let none = Value::none();
                Some(Ok(Value::tuple_pair(
                    data.slice(i0, &none),
                    data.slice(i1, &none),
                )))
            }) {
                Some(Some(res)) => return res,
                None => return Err(descriptor_error("group", MATCH_TP_NAME, this)),
                Some(None) => {}
            }
        }
        [a, b, c] if a.name.is_none() && b.name.is_none() && c.name.is_none() => {
            match with_match_data_direct(this, |data| {
                let i0 = match match_index_fast(data, &a.value)? {
                    Ok(i) => i,
                    Err(err) => return Some(Err(err)),
                };
                let i1 = match match_index_fast(data, &b.value)? {
                    Ok(i) => i,
                    Err(err) => return Some(Err(err)),
                };
                let i2 = match match_index_fast(data, &c.value)? {
                    Ok(i) => i,
                    Err(err) => return Some(Err(err)),
                };
                let none = Value::none();
                Some(Ok(Value::tuple_triple(
                    data.slice(i0, &none),
                    data.slice(i1, &none),
                    data.slice(i2, &none),
                )))
            }) {
                Some(Some(res)) => return res,
                None => return Err(descriptor_error("group", MATCH_TP_NAME, this)),
                Some(None) => {}
            }
        }
        _ => {}
    }
    with_match_self(this, "group", |data| {
        if rest.iter().any(|arg| arg.name.is_some()) {
            return Err(type_error("Match.group() takes no keyword arguments"));
        }
        let none = Value::none();
        match rest {
            [] => Ok(data.slice(0, &none)),
            [one] => {
                let index = match_index(interp, data, &one.value)?;
                Ok(data.slice(index, &none))
            }
            [a, b] => {
                let i0 = match_index(interp, data, &a.value)?;
                let i1 = match_index(interp, data, &b.value)?;
                Ok(Value::tuple_pair(
                    data.slice(i0, &none),
                    data.slice(i1, &none),
                ))
            }
            [a, b, c] => {
                let i0 = match_index(interp, data, &a.value)?;
                let i1 = match_index(interp, data, &b.value)?;
                let i2 = match_index(interp, data, &c.value)?;
                Ok(Value::tuple_triple(
                    data.slice(i0, &none),
                    data.slice(i1, &none),
                    data.slice(i2, &none),
                ))
            }
            many => {
                let mut items = Vec::with_capacity(many.len());
                for arg in many {
                    let index = match_index(interp, data, &arg.value)?;
                    items.push(data.slice(index, &none));
                }
                Ok(Value::tuple(items))
            }
        }
    })
}

/// `Match.__getitem__(group)`.
pub(super) fn match_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    if let [item] = rest {
        match with_match_data_direct(this, |data| {
            match_index_fast(data, &item.value)
                .map(|res| res.map(|index| data.slice(index, &Value::none())))
        }) {
            Some(Some(res)) => return res,
            None => return Err(descriptor_error("__getitem__", MATCH_TP_NAME, this)),
            Some(None) => {}
        }
    }
    with_match_self(this, "__getitem__", |data| {
        let [item] = rest else {
            return Err(type_error(format!(
                "expected 1 argument, got {}",
                rest.len()
            )));
        };
        let index = match_index(interp, data, &item.value)?;
        Ok(data.slice(index, &Value::none()))
    })
}

/// Extract optional `default=None` argument without allocating `parse_args`
/// buffers for the common 0-arg / 1-arg shapes.
#[inline]
fn parse_default_arg(fname: &str, rest: &[ExpandedCallArg]) -> Result<Value> {
    match rest {
        [] => Ok(Value::none()),
        [only] if only.name.is_none() || only.name.as_deref() == Some("default") => {
            Ok(only.value.clone())
        }
        _ => {
            let slots = parse_args(fname, &["default"], 0, rest)?;
            Ok(required(&slots[0]))
        }
    }
}

/// `Match.groups(default=None)`.
pub(super) fn match_groups(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    with_match_data_direct(this, |data| {
        let default = parse_default_arg("groups", rest)?;
        let count = data.regs.len().saturating_sub(1);
        Ok(match count {
            0 => Value::tuple_from_slice(&[]),
            1 => Value::tuple_from_slice(&[data.slice(1, &default)]),
            2 => Value::tuple_pair(data.slice(1, &default), data.slice(2, &default)),
            3 => Value::tuple_triple(
                data.slice(1, &default),
                data.slice(2, &default),
                data.slice(3, &default),
            ),
            _ => Value::tuple(
                (1..data.regs.len())
                    .map(|index| data.slice(index, &default))
                    .collect(),
            ),
        })
    })
    .unwrap_or_else(|| Err(descriptor_error("groups", MATCH_TP_NAME, this)))
}

/// `Match.groupdict(default=None)`.
pub(super) fn match_groupdict(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    with_match_data_direct(this, |data| {
        let default = parse_default_arg("groupdict", rest)?;
        let dict = Value::dict(PyDict::default());
        for (name, &index) in &data.pat().groupindex {
            dict.dict_insert(PyKey::str_from(name), data.slice(index as usize, &default))?;
        }
        Ok(dict)
    })
    .unwrap_or_else(|| Err(descriptor_error("groupdict", MATCH_TP_NAME, this)))
}

#[derive(Clone, Copy)]
pub(super) enum SpanPart {
    Start,
    End,
    Span,
}

#[inline]
fn span_value((from, to): (isize, isize), part: SpanPart) -> Value {
    match part {
        SpanPart::Start => Value::int(from as i64),
        SpanPart::End => Value::int(to as i64),
        SpanPart::Span => Value::tuple_pair(Value::int(from as i64), Value::int(to as i64)),
    }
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
    match rest {
        [] => {
            return with_match_data_direct(this, |data| span_value(data.regs[0], part))
                .ok_or_else(|| descriptor_error(name, MATCH_TP_NAME, this));
        }
        [group] if group.name.is_none() => {
            match with_match_data_direct(this, |data| {
                match_index_fast(data, &group.value)
                    .map(|res| res.map(|index| span_value(data.regs[index], part)))
            }) {
                Some(Some(res)) => return res,
                None => return Err(descriptor_error(name, MATCH_TP_NAME, this)),
                Some(None) => {}
            }
        }
        _ => {}
    }
    with_match_self(this, name, |data| {
        if rest.iter().any(|arg| arg.name.is_some()) {
            return Err(type_error(format!(
                "Match.{name}() takes no keyword arguments"
            )));
        }
        let index = match rest {
            [] => 0,
            [group] => match_index(interp, data, &group.value)?,
            _ => {
                return Err(type_error(format!(
                    "{name} expected at most 1 argument, got {}",
                    rest.len()
                )));
            }
        };
        Ok(span_value(data.regs[index], part))
    })
}

/// `Match.expand(template)`.
pub(super) fn match_expand(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    with_match_self(this, "expand", |data| {
        let repl = match rest {
            [only] if only.name.is_none() => only.value.clone(),
            _ => {
                let slots = parse_args("expand", &["template"], 1, rest)?;
                required(&slots[0])
            }
        };
        let compiled = template::compile(interp, data.pat(), &repl)?;
        let mut out = template::Joiner::new(compiled.is_bytes, 0);
        template::expand_into(interp, &compiled, &data.subj, &mut out, |index| {
            data.units(index)
        })?;
        out.finish()
    })
}

/// A `Match` attribute.
pub(super) fn match_attr(this: &Value, name: &str) -> Result<Value> {
    with_match_data_direct(this, |data| match name {
        "string" => data.subj.original.clone(),
        "re" => data.pattern.clone(),
        "pos" => Value::int(data.pos as i64),
        "endpos" => {
            let endpos = if data.endpos == ENDPOS_FULL {
                data.subj.char_len()
            } else {
                data.endpos
            };
            Value::int(endpos as i64)
        }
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
                .and_then(|index| data.pat().indexgroup.get(index))
                .and_then(Option::as_ref);
            match name {
                Some(name) => Value::string(name),
                None => Value::none(),
            }
        }
        _ => {
            // `regs`: built once.
            {
                let cached = data.regs_value.borrow();
                if !cached.is_unset() {
                    return cached.clone();
                }
            }
            let pair = |(from, to): (isize, isize)| {
                Value::tuple_pair(Value::int(from as i64), Value::int(to as i64))
            };
            let regs = match data.regs.as_slice() {
                [r0] => Value::tuple_from_slice(&[pair(*r0)]),
                [r0, r1] => Value::tuple_pair(pair(*r0), pair(*r1)),
                [r0, r1, r2] => Value::tuple_triple(pair(*r0), pair(*r1), pair(*r2)),
                slice => Value::tuple(slice.iter().copied().map(pair).collect()),
            };
            *data.regs_value.borrow_mut() = regs.clone();
            regs
        }
    })
    .ok_or_else(|| descriptor_error(name, MATCH_TP_NAME, this))
}

/// `match_repr`.
pub(super) fn match_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args)?;
    with_match_self(this, "__repr__", |data| {
        let group0 = data.slice(0, &Value::none());
        let repr = crate::interpreter::render_value_repr(interp, &group0)?;
        let (from, to) = data.regs[0];
        Ok(Value::string(format!(
            "<re.Match object; span=({from}, {to}), match={repr}>"
        )))
    })
}

#[cfg(test)]
mod layout_tests {
    use super::{MatchData, POOL_MATCH_DATA, POOL_MATCH_DATA_CAP};
    use crate::interpreter::Interpreter;
    use crate::value::ValueKind;

    fn pool_len() -> usize {
        POOL_MATCH_DATA.with(|pool| pool.borrow().cells.len())
    }

    #[test]
    fn match_data_compact_size() {
        assert!(
            std::mem::size_of::<MatchData>() <= 240,
            "MatchData grew to {} bytes",
            std::mem::size_of::<MatchData>()
        );
    }

    #[test]
    fn match_data_pool_recycles_and_wires_pattern_fast_methods() {
        std::thread::spawn(|| {
            assert_eq!(pool_len(), 0);
            let mut interp = Interpreter::default();
            let re_mod = interp.load_module("re").expect("re module");
            let pat_cls_val = interp.get_attr(&re_mod, "Pattern").expect("Pattern class");
            let ValueKind::PyClass(pat_cls) = pat_cls_val.kind() else {
                panic!("re.Pattern must be a class");
            };
            for (method, expected) in [
                ("search", "re.Pattern.search"),
                ("match", "re.Pattern.match"),
                ("fullmatch", "re.Pattern.fullmatch"),
                ("finditer", "re.Pattern.finditer"),
            ] {
                let attr = crate::interpreter::lookup_class_attr(pat_cls, method).expect(method);
                assert!(
                    matches!(attr.kind(), ValueKind::BuiltinFunction(n) if n == expected),
                    "unexpected Pattern.{method} registry name: {attr:?}"
                );
            }

            // Run both ASCII and non-ASCII matches and verify pool reuse + cap.
            let (stmts, _) = Interpreter::parse_source_to_stmts_with_linenos(concat!(
                "import re\n",
                "p = re.compile(r'(\\w+)')\n",
                "for _ in range(32):\n",
                "    m = p.search('こんにちは世界 abc')\n",
                "    assert m.span() == (0, 7)\n",
                "    assert m.group(1) == 'こんにちは世界'\n",
                "ms = [p.search('αβγ def') for _ in range(24)]\n",
                "assert all(m.group(0) == 'αβγ' for m in ms)\n",
                "ms.clear()\n",
            ))
            .expect("parse re pool smoke");
            interp.exec_program(&stmts, false).expect("re pool smoke");
            let parked = pool_len();
            assert!(
                (1..=POOL_MATCH_DATA_CAP).contains(&parked),
                "expected 1..={POOL_MATCH_DATA_CAP} parked MatchData cells, got {parked}"
            );
        })
        .join()
        .expect("match_data pool test thread");
    }

    #[test]
    fn pattern_finditer_fast_lane_and_inline_8_regs() {
        let mut interp = Interpreter::default();
        let (stmts, _) = Interpreter::parse_source_to_stmts_with_linenos(concat!(
            "import re\n",
            "def call_fi(p, s):\n",
            "    return list(p.finditer(s))\n",
            "p7 = re.compile(r'(a)(b)(c)(d)(e)(f)(g)')\n",
            "p8 = re.compile(r'(a)(b)(c)(d)(e)(f)(g)(h)')\n",
            "for _ in range(3):\n",
            "    assert len(call_fi(p7, 'abcdefg')) == 1\n",
            "m7 = p7.search('abcdefg')\n",
            "m8 = p8.search('abcdefgh')\n",
        ))
        .expect("parse finditer test");
        interp
            .exec_program(&stmts, false)
            .expect("exec finditer test");

        let p7 = interp.lookup_name("p7").expect("p7 lookup").expect("p7");
        let s = crate::value::Value::string("abcdefg");
        let fi = super::pattern_finditer_fast(&mut interp, &p7, &[s])
            .expect("fast call ok")
            .expect("exact str handled by fast lane");
        assert!(matches!(fi.kind(), ValueKind::Generator(_)));

        let m7 = interp.lookup_name("m7").expect("m7 lookup").expect("m7");
        let (len7, spilled7) =
            super::with_match_data_direct(&m7, |d| (d.regs.len(), d.regs.spilled()))
                .expect("m7 MatchData");
        assert_eq!(len7, 8);
        assert!(!spilled7, "7 capture groups (8 spans) must fit inline");

        let m8 = interp.lookup_name("m8").expect("m8 lookup").expect("m8");
        let (len8, spilled8) =
            super::with_match_data_direct(&m8, |d| (d.regs.len(), d.regs.spilled()))
                .expect("m8 MatchData");
        assert_eq!(len8, 9);
        assert!(spilled8, "8 capture groups (9 spans) must spill");
    }
}
