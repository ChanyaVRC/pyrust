//! `unified_diff`, `context_diff`, `_check_types`, `diff_bytes` and the
//! `_format_range_*` helpers.
//!
//! Both diff formats are generators that do nothing until their first
//! `next()`: then `_check_types` runs, the line-level matcher is built and
//! the groups of `get_grouped_opcodes(n)` are formatted one at a time.

use std::collections::VecDeque;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::matcher::{Matcher, Opcode, opcode_value};
use super::seqmatcher::grouped_opcodes;
use super::support::{
    GenBody, PyIter, arith, builtin_exception, call, call_builtin, call_method, chain_exception,
    collect, compare, frame, generator, global, is_stock, is_str, item, item_at, percent, prefixed,
    slice_items, small_int, str_of, truthy, try_swallow, type_error, type_name, unpack,
};

// --- _format_range_unified / _format_range_context --------------------------------------------

/// `'{}'.format(value)`.
fn format_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(n) = small_int(value)
        && !matches!(value.kind(), ValueKind::Bool(_))
    {
        return Ok(n.to_string());
    }
    let text = call_builtin(interp, "format", std::slice::from_ref(value))?;
    Ok(str_of(&text).unwrap_or_default())
}

/// `_format_range_unified(start, stop)`.
pub(super) fn format_range_unified(
    interp: &mut Interpreter,
    start: &Value,
    stop: &Value,
) -> Result<String> {
    let one = Value::int(1);
    let mut beginning = arith(interp, start, BinaryOp::Add, &one)?;
    let length = arith(interp, stop, BinaryOp::Sub, start)?;
    if compare(interp, &length, BinaryOp::Eq, &one)? {
        return format_text(interp, &beginning);
    }
    if !truthy(interp, &length)? {
        beginning = arith(interp, &beginning, BinaryOp::Sub, &one)?;
    }
    Ok(format!(
        "{},{}",
        format_text(interp, &beginning)?,
        format_text(interp, &length)?
    ))
}

/// `_format_range_context(start, stop)`.
pub(super) fn format_range_context(
    interp: &mut Interpreter,
    start: &Value,
    stop: &Value,
) -> Result<String> {
    let one = Value::int(1);
    let mut beginning = arith(interp, start, BinaryOp::Add, &one)?;
    let length = arith(interp, stop, BinaryOp::Sub, start)?;
    if !truthy(interp, &length)? {
        beginning = arith(interp, &beginning, BinaryOp::Sub, &one)?;
    }
    if compare(interp, &length, BinaryOp::Le, &one)? {
        return format_text(interp, &beginning);
    }
    let end = arith(interp, &beginning, BinaryOp::Add, &length)?;
    let end = arith(interp, &end, BinaryOp::Sub, &one)?;
    Ok(format!(
        "{},{}",
        format_text(interp, &beginning)?,
        format_text(interp, &end)?
    ))
}

pub(super) fn format_range_unified_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::FORMAT_RANGE_UNIFIED, args)?;
    let start = bound.or_none(0);
    let stop = bound.or_none(1);
    Ok(Value::string(format_range_unified(interp, &start, &stop)?))
}

pub(super) fn format_range_context_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::FORMAT_RANGE_CONTEXT, args)?;
    let start = bound.or_none(0);
    let stop = bound.or_none(1);
    Ok(Value::string(format_range_context(interp, &start, &stop)?))
}

// --- _check_types ---------------------------------------------------------------------------

/// `_check_types(a, b, *args)`.
pub(super) fn check_types(
    interp: &mut Interpreter,
    a: &Value,
    b: &Value,
    rest: &[Value],
) -> Result<()> {
    for seq in [a, b] {
        if truthy(interp, seq)? {
            let first = item(interp, seq, 0)?;
            if !is_str(&first) {
                let msg = percent(
                    interp,
                    "lines to compare must be str, not %s (%r)",
                    Value::tuple(vec![Value::string(type_name(&first)), first]),
                )?;
                return Err(type_error(str_of(&msg).unwrap_or_default()));
            }
        }
    }
    for arg in rest {
        if !is_str(arg) {
            let msg = percent(
                interp,
                "all arguments must be str, not: %r",
                Value::tuple(vec![arg.clone()]),
            )?;
            return Err(type_error(str_of(&msg).unwrap_or_default()));
        }
    }
    Ok(())
}

pub(super) fn check_types_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::CHECK_TYPES, args)?;
    let a = bound.or_none(0);
    let b = bound.or_none(1);
    let rest = std::mem::take(&mut bound.var_pos);
    check_types(interp, &a, &b, &rest)?;
    Ok(Value::none())
}

// --- the groups -------------------------------------------------------------------------------

/// The groups of `SequenceMatcher(None, a, b).get_grouped_opcodes(n)`.
enum Groups {
    /// Computed by the internal matcher.
    Native(VecDeque<Value>),
    /// The generator of a Python-level matcher.
    Py(PyIter),
}

impl Groups {
    fn new(interp: &mut Interpreter, a: &Value, b: &Value, n: &Value) -> Result<Self> {
        let class = global(interp, "SequenceMatcher")?;
        if is_stock(&class, |state| &state.sequence_matcher) {
            let mut matcher = Matcher::new(interp, Value::none(), a.clone(), b.clone())?;
            let codes = matcher.opcodes(interp)?;
            if let Some(n) = small_int(n)
                && !matches!(n, i64::MIN | i64::MAX)
            {
                return Ok(Self::Native(native_groups(&codes, n)));
            }
            let list = Value::list(codes.iter().map(opcode_value).collect());
            return Ok(Self::Native(grouped_opcodes(interp, list, n)?));
        }
        let matcher = call(interp, class, &[Value::none(), a.clone(), b.clone()])?;
        let groups = call_method(
            interp,
            &matcher,
            "get_grouped_opcodes",
            std::slice::from_ref(n),
        )?;
        Ok(Self::Py(PyIter::new(interp, &groups)?))
    }

    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self {
            Self::Native(groups) => Ok(groups.pop_front()),
            Self::Py(iter) => iter.next(interp),
        }
    }
}

/// `get_grouped_opcodes(n)` over native opcodes for an `int` `n`.
fn native_groups(codes: &[Opcode], n: i64) -> VecDeque<Value> {
    use super::matcher::Tag;
    let to_i = |v: usize| i64::try_from(v).unwrap_or(i64::MAX);
    let mut codes: Vec<(Tag, i64, i64, i64, i64)> = codes
        .iter()
        .map(|&(tag, i1, i2, j1, j2)| (tag, to_i(i1), to_i(i2), to_i(j1), to_i(j2)))
        .collect();
    if codes.is_empty() {
        codes.push((Tag::Equal, 0, 1, 0, 1));
    }
    let sat_add = |x: i64, y: i64| x.saturating_add(y);
    let sat_sub = |x: i64, y: i64| x.saturating_sub(y);
    // Fixup leading and trailing groups if they show no changes.
    if let Some(first) = codes.first_mut()
        && first.0 == Tag::Equal
    {
        let (tag, i1, i2, j1, j2) = *first;
        *first = (tag, i1.max(sat_sub(i2, n)), i2, j1.max(sat_sub(j2, n)), j2);
    }
    if let Some(last) = codes.last_mut()
        && last.0 == Tag::Equal
    {
        let (tag, i1, i2, j1, j2) = *last;
        *last = (tag, i1, i2.min(sat_add(i1, n)), j1, j2.min(sat_add(j1, n)));
    }
    let tuple = |(tag, i1, i2, j1, j2): (Tag, i64, i64, i64, i64)| {
        Value::tuple(vec![
            Value::string(tag.name()),
            Value::int(i1),
            Value::int(i2),
            Value::int(j1),
            Value::int(j2),
        ])
    };
    let nn = sat_add(n, n);
    let mut groups = VecDeque::new();
    let mut group = Vec::new();
    for (tag, mut i1, i2, mut j1, j2) in codes {
        if tag == Tag::Equal && sat_sub(i2, i1) > nn {
            group.push(tuple((
                tag,
                i1,
                i2.min(sat_add(i1, n)),
                j1,
                j2.min(sat_add(j1, n)),
            )));
            groups.push_back(Value::list(std::mem::take(&mut group)));
            i1 = i1.max(sat_sub(i2, n));
            j1 = j1.max(sat_sub(j2, n));
        }
        group.push(tuple((tag, i1, i2, j1, j2)));
    }
    let lone_equal = group.len() == 1
        && group[0]
            .as_tuple()
            .and_then(|items| items.first().and_then(Value::as_str).map(|t| t == "equal"))
            .unwrap_or(false);
    if !group.is_empty() && !lone_equal {
        groups.push_back(Value::list(group));
    }
    groups
}

/// `tag in names` for a `{...}` literal of tag names.
fn tag_in(interp: &mut Interpreter, tag: &Value, names: &[&str]) -> Result<bool> {
    if let Some(text) = tag.as_str() {
        return Ok(names.contains(&text));
    }
    for name in names {
        if compare(interp, tag, BinaryOp::Eq, &Value::string(*name))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The items of a group (`for tag, i1, i2, j1, j2 in group`).
fn group_codes(interp: &mut Interpreter, group: &Value) -> Result<Vec<[Value; 5]>> {
    let mut out = Vec::new();
    for code in collect(interp, group)? {
        out.push(unpack::<5>(interp, &code)?);
    }
    Ok(out)
}

// --- unified_diff / context_diff ------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Unified,
    Context,
}

struct Diff {
    format: Format,
    a: Value,
    b: Value,
    fromfile: Value,
    tofile: Value,
    fromfiledate: Value,
    tofiledate: Value,
    n: Value,
    lineterm: Value,
    groups: Option<Groups>,
    started: bool,
    pending: VecDeque<Value>,
}

/// `'\t{}'.format(date) if date else ''`.
fn date_suffix(interp: &mut Interpreter, date: &Value) -> Result<String> {
    if truthy(interp, date)? {
        Ok(format!("\t{}", format_text(interp, date)?))
    } else {
        Ok(String::new())
    }
}

/// `prefix + line` for every line of `seq[lo:hi]`.
fn push_lines(
    interp: &mut Interpreter,
    out: &mut VecDeque<Value>,
    prefix: &str,
    seq: &Value,
    lo: &Value,
    hi: &Value,
) -> Result<()> {
    for line in slice_items(interp, seq, lo, hi)? {
        out.push_back(prefixed(interp, prefix, &line)?);
    }
    Ok(())
}

/// `prefix[tag]` of `context_diff`.
fn context_prefix(interp: &mut Interpreter, tag: &Value) -> Result<&'static str> {
    for (name, prefix) in [
        ("insert", "+ "),
        ("delete", "- "),
        ("replace", "! "),
        ("equal", "  "),
    ] {
        if tag_in(interp, tag, &[name])? {
            return Ok(prefix);
        }
    }
    let exc = builtin_exception(interp, "KeyError", std::slice::from_ref(tag))?;
    Err(PyError::raised(exc))
}

impl Diff {
    fn text(&self, interp: &mut Interpreter, value: &Value) -> Result<String> {
        format_text(interp, value)
    }

    fn header(&mut self, interp: &mut Interpreter) -> Result<()> {
        let fromdate = date_suffix(interp, &self.fromfiledate.clone())?;
        let todate = date_suffix(interp, &self.tofiledate.clone())?;
        let fromfile = self.text(interp, &self.fromfile.clone())?;
        let tofile = self.text(interp, &self.tofile.clone())?;
        let lineterm = self.text(interp, &self.lineterm.clone())?;
        let (from_mark, to_mark) = match self.format {
            Format::Unified => ("---", "+++"),
            Format::Context => ("***", "---"),
        };
        self.pending.push_back(Value::string(format!(
            "{from_mark} {fromfile}{fromdate}{lineterm}"
        )));
        self.pending.push_back(Value::string(format!(
            "{to_mark} {tofile}{todate}{lineterm}"
        )));
        Ok(())
    }

    fn group(&mut self, interp: &mut Interpreter, group: &Value) -> Result<()> {
        if !self.started {
            self.started = true;
            self.header(interp)?;
        }
        let first = item_at(interp, group, &Value::int(0))?;
        let last = item_at(interp, group, &Value::int(-1))?;
        let f1 = item_at(interp, &first, &Value::int(1))?;
        let l2 = item_at(interp, &last, &Value::int(2))?;
        let f3 = item_at(interp, &first, &Value::int(3))?;
        let l4 = item_at(interp, &last, &Value::int(4))?;
        let lineterm = format_text(interp, &self.lineterm)?;
        let codes = group_codes(interp, group)?;
        let (a, b) = (self.a.clone(), self.b.clone());
        let mut out = VecDeque::new();
        match self.format {
            Format::Unified => {
                let file1 = format_range_unified(interp, &f1, &l2)?;
                let file2 = format_range_unified(interp, &f3, &l4)?;
                out.push_back(Value::string(format!("@@ -{file1} +{file2} @@{lineterm}")));
                for [tag, i1, i2, j1, j2] in &codes {
                    if tag_in(interp, tag, &["equal"])? {
                        push_lines(interp, &mut out, " ", &a, i1, i2)?;
                        continue;
                    }
                    if tag_in(interp, tag, &["replace", "delete"])? {
                        push_lines(interp, &mut out, "-", &a, i1, i2)?;
                    }
                    if tag_in(interp, tag, &["replace", "insert"])? {
                        push_lines(interp, &mut out, "+", &b, j1, j2)?;
                    }
                }
            }
            Format::Context => {
                out.push_back(Value::string(format!("***************{lineterm}")));
                let file1 = format_range_context(interp, &f1, &l2)?;
                out.push_back(Value::string(format!("*** {file1} ****{lineterm}")));
                let mut any_a = false;
                for [tag, ..] in &codes {
                    if tag_in(interp, tag, &["replace", "delete"])? {
                        any_a = true;
                        break;
                    }
                }
                if any_a {
                    for [tag, i1, i2, _, _] in &codes {
                        if !tag_in(interp, tag, &["insert"])? {
                            let prefix = context_prefix(interp, tag)?;
                            push_lines(interp, &mut out, prefix, &a, i1, i2)?;
                        }
                    }
                }
                let file2 = format_range_context(interp, &f3, &l4)?;
                out.push_back(Value::string(format!("--- {file2} ----{lineterm}")));
                let mut any_b = false;
                for [tag, ..] in &codes {
                    if tag_in(interp, tag, &["replace", "insert"])? {
                        any_b = true;
                        break;
                    }
                }
                if any_b {
                    for [tag, _, _, j1, j2] in &codes {
                        if !tag_in(interp, tag, &["delete"])? {
                            let prefix = context_prefix(interp, tag)?;
                            push_lines(interp, &mut out, prefix, &b, j1, j2)?;
                        }
                    }
                }
            }
        }
        self.pending.extend(out);
        Ok(())
    }
}

impl GenBody for Diff {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if self.groups.is_none() {
            let _frame = frame(interp)?;
            let rest = [
                self.fromfile.clone(),
                self.tofile.clone(),
                self.fromfiledate.clone(),
                self.tofiledate.clone(),
                self.lineterm.clone(),
            ];
            check_types(interp, &self.a.clone(), &self.b.clone(), &rest)?;
            self.groups = Some(Groups::new(
                interp,
                &self.a.clone(),
                &self.b.clone(),
                &self.n.clone(),
            )?);
        }
        loop {
            if let Some(line) = self.pending.pop_front() {
                return Ok(Some(line));
            }
            let Some(groups) = self.groups.as_mut() else {
                return Ok(None);
            };
            let Some(group) = groups.next(interp)? else {
                return Ok(None);
            };
            self.group(interp, &group)?;
        }
    }
}

fn diff_fn(_interp: &mut Interpreter, args: &[ExpandedCallArg], format: Format) -> Result<Value> {
    let sig = match format {
        Format::Unified => &args::UNIFIED_DIFF,
        Format::Context => &args::CONTEXT_DIFF,
    };
    let mut bound = bind(sig, args)?;
    Ok(generator(Diff {
        format,
        a: bound.or_none(0),
        b: bound.or_none(1),
        fromfile: bound.or_empty(2),
        tofile: bound.or_empty(3),
        fromfiledate: bound.or_empty(4),
        tofiledate: bound.or_empty(5),
        n: bound.or(6, || Value::int(3)),
        lineterm: bound.or(7, || Value::string("\n")),
        groups: None,
        started: false,
        pending: VecDeque::new(),
    }))
}

pub(super) fn unified_diff(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    diff_fn(interp, args, Format::Unified)
}

pub(super) fn context_diff(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    diff_fn(interp, args, Format::Context)
}

// --- diff_bytes -------------------------------------------------------------------------------

/// `decode(s)` of `diff_bytes`.
fn decode(interp: &mut Interpreter, s: &Value) -> Result<Value> {
    let attempt = try_swallow(
        || {
            call_method(
                interp,
                s,
                "decode",
                &[Value::string("ascii"), Value::string("surrogateescape")],
            )
        },
        |err| err.class_name_is("AttributeError"),
    )?;
    match attempt {
        Ok(text) => Ok(text),
        Err(err) => {
            let msg = percent(
                interp,
                "all arguments must be bytes, not %s (%r)",
                Value::tuple(vec![Value::string(type_name(s)), s.clone()]),
            )?;
            let exc = builtin_exception(interp, "TypeError", &[msg])?;
            let cause = interp.materialize_pyerror(err)?;
            chain_exception(interp, &exc, cause.clone(), cause)?;
            Err(PyError::raised(exc))
        }
    }
}

struct DiffBytes {
    args: Option<[Value; 9]>,
    lines: Option<PyIter>,
}

impl GenBody for DiffBytes {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(
            [
                dfunc,
                a,
                b,
                fromfile,
                tofile,
                fromfiledate,
                tofiledate,
                n,
                lineterm,
            ],
        ) = self.args.take()
        {
            let _frame = frame(interp)?;
            let mut decoded_a = Vec::new();
            let iter = PyIter::new(interp, &a)?;
            while let Some(line) = iter.next(interp)? {
                decoded_a.push(decode(interp, &line)?);
            }
            let mut decoded_b = Vec::new();
            let iter = PyIter::new(interp, &b)?;
            while let Some(line) = iter.next(interp)? {
                decoded_b.push(decode(interp, &line)?);
            }
            let fromfile = decode(interp, &fromfile)?;
            let tofile = decode(interp, &tofile)?;
            let fromfiledate = decode(interp, &fromfiledate)?;
            let tofiledate = decode(interp, &tofiledate)?;
            let lineterm = decode(interp, &lineterm)?;
            let lines = call(
                interp,
                dfunc,
                &[
                    Value::list(decoded_a),
                    Value::list(decoded_b),
                    fromfile,
                    tofile,
                    fromfiledate,
                    tofiledate,
                    n,
                    lineterm,
                ],
            )?;
            self.lines = Some(PyIter::new(interp, &lines)?);
        }
        let Some(lines) = self.lines.as_ref() else {
            return Ok(None);
        };
        match lines.next(interp)? {
            Some(line) => Ok(Some(call_method(
                interp,
                &line,
                "encode",
                &[Value::string("ascii"), Value::string("surrogateescape")],
            )?)),
            None => Ok(None),
        }
    }
}

pub(super) fn diff_bytes(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::DIFF_BYTES, args)?;
    let empty = || Value::bytes(Vec::new());
    Ok(generator(DiffBytes {
        args: Some([
            bound.or_none(0),
            bound.or_none(1),
            bound.or_none(2),
            bound.or(3, empty),
            bound.or(4, empty),
            bound.or(5, empty),
            bound.or(6, empty),
            bound.or(7, || Value::int(3)),
            bound.or(8, || Value::bytes(b"\n".to_vec())),
        ]),
        lines: None,
    }))
}
