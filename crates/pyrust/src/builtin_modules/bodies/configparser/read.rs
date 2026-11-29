//! `RawConfigParser._read` and `_join_multiline_values`.
//!
//! The loop follows the CPython source statement by statement: every
//! attribute it reads (`self._inline_comment_prefixes`, `self.NONSPACECRE`,
//! `self.SECTCRE`, `self._optcre`, `self._strict`, ...) is read where the
//! source reads it, and every method it calls goes through `self`.  An exact
//! `str` line with `str` comment prefixes is scanned natively (code-point
//! positions, Python whitespace), and the module's own patterns are matched
//! by `scan.rs`; anything else takes the generic object protocols.

use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::dispatch::{Id, Resolved, resolve};
use super::interpolation::{before_read_callee, callable};
use super::parser::{
    call_handle_error, is_list, list_append, new_section_dict, option_pattern, optionxform,
};
use super::scan;
use super::support::{
    Generation, Items, PyIter, Text, attr, call, call_builtin, call_method, chain, collect,
    contains, equals, frame, generation_for, getitem, greater, is_space, is_stock, join, new_dict,
    new_set, raise_global, rstrip, set_add, setitem, strip, truthy,
};

/// `sys.maxsize` on a 64-bit build.
const MAXSIZE: i64 = i64::MAX;

/// Where the lines come from.
pub(super) enum Lines {
    /// `io.StringIO(string)` iterated natively: the text and the byte
    /// position of the next line.
    Native(Value, usize),
    /// `enumerate(fp, start=1)` over any iterable.
    Python(Value),
}

enum LineSource {
    Native(Value, usize),
    Python(PyIter),
}

impl LineSource {
    fn new(interp: &mut Interpreter, lines: Lines) -> Result<Self> {
        Ok(match lines {
            Lines::Native(text, pos) => LineSource::Native(text, pos),
            Lines::Python(fp) => LineSource::Python(PyIter::new(interp, &fp)?),
        })
    }

    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self {
            LineSource::Python(iter) => iter.next(interp),
            LineSource::Native(text, pos) => {
                let s = text.as_str().unwrap_or_default();
                if *pos >= s.len() {
                    return Ok(None);
                }
                // StringIO's default `newline='\n'` splits after `\n` only.
                let end = s.as_bytes()[*pos..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(s.len(), |p| *pos + p + 1);
                let line = if *pos == 0 && end == s.len() {
                    text.clone()
                } else {
                    Value::string(&s[*pos..end])
                };
                *pos = end;
                Ok(Some(line))
            }
        }
    }
}

/// The loop variables of `_read`.
struct ReadState {
    elements_added: Value,
    cursect: Value,
    sectname: Value,
    optname: Value,
    indent_level: Value,
    e: Value,
}

/// `RawConfigParser._read(self, fp, fpname)`.
pub(super) fn read_impl(
    interp: &mut Interpreter,
    this: &Value,
    lines: Lines,
    fpname: &Value,
) -> Result<()> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let mut state = ReadState {
        elements_added: new_set(),
        cursect: Value::none(),
        sectname: Value::none(),
        optname: Value::none(),
        indent_level: Value::int(0),
        e: Value::none(),
    };
    let body = (|| -> Result<()> {
        let mut source = LineSource::new(interp, lines)?;
        let mut lineno: i64 = 0;
        while let Some(line) = source.next(interp)? {
            lineno += 1;
            read_line(interp, this, &generation, &mut state, fpname, lineno, line)?;
        }
        Ok(())
    })();
    // finally: self._join_multiline_values()
    let joined = call_join(interp, this);
    match (body, joined) {
        (Err(err), Ok(())) => return Err(err),
        (Err(err), Err(join_err)) => return Err(chain(interp, join_err, err, false)),
        (Ok(()), Err(join_err)) => return Err(join_err),
        (Ok(()), Ok(())) => {}
    }
    if truthy(interp, &state.e)? {
        return Err(PyError::raised(state.e));
    }
    Ok(())
}

/// `{p: -1 for p in prefixes}` for exact `str` prefixes, as code points.
fn dedup_prefixes(items: &[Value]) -> Vec<Vec<u32>> {
    let mut out: Vec<(&str, Vec<u32>)> = Vec::new();
    for item in items {
        let s = item.as_str().unwrap_or_default();
        if !out.iter().any(|(seen, _)| *seen == s) {
            out.push((s, super::support::codepoints(s)));
        }
    }
    out.into_iter().map(|(_, cps)| cps).collect()
}

/// Where the inline comment starts (`comment_start`, natively).
fn inline_comment_native(text: &Text, prefixes: &[Vec<u32>]) -> usize {
    let mut comment_start = usize::MAX;
    let mut live: Vec<(&[u32], i64)> = prefixes.iter().map(|p| (p.as_slice(), -1)).collect();
    while comment_start == usize::MAX && !live.is_empty() {
        let mut next = Vec::with_capacity(live.len());
        for (prefix, index) in live {
            let start = usize::try_from(index + 1).unwrap_or(0);
            let Some(found) = text.find(prefix, start) else {
                continue;
            };
            next.push((prefix, found as i64));
            if found == 0 || (found > 0 && is_space(text.cps[found - 1])) {
                comment_start = comment_start.min(found);
            }
        }
        live = next;
    }
    comment_start
}

/// The inline comment loop through the object protocols.
fn inline_comment_generic(
    interp: &mut Interpreter,
    line: &Value,
    prefixes: &[Value],
) -> Result<Value> {
    let maxsize = Value::int(MAXSIZE);
    let mut comment_start = maxsize.clone();
    let mut live = new_dict();
    for prefix in prefixes {
        setitem(interp, &live, prefix.clone(), Value::int(-1))?;
    }
    while equals(interp, &comment_start, &maxsize)? && truthy(interp, &live)? {
        let next = new_dict();
        let mut entries = Items::of(interp, &live)?;
        while let Some((prefix, index)) = entries.next(interp)? {
            let from = super::support::add(interp, &index, &Value::int(1))?;
            let index = call_method(interp, line, "find", &[prefix.clone(), from])?;
            if equals(interp, &index, &Value::int(-1))? {
                continue;
            }
            setitem(interp, &next, prefix, index.clone())?;
            let starts_comment = if equals(interp, &index, &Value::int(0))? {
                true
            } else if greater(interp, &index, &Value::int(0))? {
                let before =
                    interp.eval_binary(index.clone(), crate::ast::BinaryOp::Sub, Value::int(1))?;
                let ch = getitem(interp, line, &before)?;
                let space = call_method(interp, &ch, "isspace", &[])?;
                truthy(interp, &space)?
            } else {
                false
            };
            if starts_comment {
                comment_start = call_builtin(interp, "min", &[comment_start, index])?;
            }
        }
        live = next;
    }
    Ok(comment_start)
}

/// `value = line[:comment_start].strip()`: an exact `str` as a code-point
/// range of its text, or any other object.
enum Subject {
    Text(Rc<Text>, usize, usize),
    Object(Value),
}

impl Subject {
    fn of(value: Value) -> Subject {
        match Text::new(&value) {
            Some(text) => {
                let n = text.len();
                Subject::Text(Rc::new(text), 0, n)
            }
            None => Subject::Object(value),
        }
    }

    fn value(&self) -> Value {
        match self {
            Subject::Text(text, lo, hi) => text.slice(*lo, *hi),
            Subject::Object(value) => value.clone(),
        }
    }

    fn is_empty(&self, interp: &mut Interpreter) -> Result<bool> {
        match self {
            Subject::Text(_, lo, hi) => Ok(lo == hi),
            Subject::Object(value) => Ok(!truthy(interp, value)?),
        }
    }
}

/// `x0, x1, x2 = value`.
fn unpack3(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value, Value)> {
    let items = collect(interp, value)?;
    match items.len() {
        3 => Ok((items[0].clone(), items[1].clone(), items[2].clone())),
        n if n < 3 => Err(super::support::value_error(format!(
            "not enough values to unpack (expected 3, got {n})"
        ))),
        _ => Err(super::support::value_error(
            "too many values to unpack (expected 3)",
        )),
    }
}

/// One iteration of `for lineno, line in enumerate(fp, start=1):`.
#[allow(clippy::too_many_arguments)]
fn read_line(
    interp: &mut Interpreter,
    this: &Value,
    generation: &Generation,
    st: &mut ReadState,
    fpname: &Value,
    lineno: i64,
    line: Value,
) -> Result<()> {
    let lineno_value = Value::int(lineno);
    let text = Text::new(&line).map(Rc::new);

    // strip inline comments
    let inline = attr(interp, this, "_inline_comment_prefixes")?;
    let inline = collect(interp, &inline)?;
    let native = text.is_some() && inline.iter().all(Value::is_str);
    // `None` is CPython's `comment_start = None`.
    let mut comment_start: Option<Value>;
    let mut native_start = usize::MAX;
    if native {
        let text = text.as_ref().expect("checked");
        native_start = inline_comment_native(text, &dedup_prefixes(&inline));
        comment_start = None;
    } else {
        comment_start = Some(inline_comment_generic(interp, &line, &inline)?);
    }

    // strip full line comments
    let comment_prefixes = attr(interp, this, "_comment_prefixes")?;
    let prefixes = PyIter::new(interp, &comment_prefixes)?;
    let mut stripped_cache: Option<(usize, usize)> = None;
    while let Some(prefix) = prefixes.next(interp)? {
        let starts = match (&text, prefix.as_str()) {
            (Some(text), Some(p)) => {
                let (lo, hi) =
                    *stripped_cache.get_or_insert_with(|| text.strip_range(0, text.len()));
                let p = super::support::codepoints(p);
                text.cps[lo..hi].starts_with(&p)
            }
            _ => {
                let stripped = strip(interp, &line)?;
                let result = call_method(interp, &stripped, "startswith", &[prefix])?;
                truthy(interp, &result)?
            }
        };
        if starts {
            if native {
                native_start = 0;
            } else {
                comment_start = Some(Value::int(0));
            }
            break;
        }
    }

    // `if comment_start == sys.maxsize: comment_start = None`, then
    // `value = line[:comment_start].strip()`.
    let (subject, comment_is_none) = if native {
        let text = text.as_ref().expect("checked");
        let end = if native_start == usize::MAX {
            text.len()
        } else {
            native_start.min(text.len())
        };
        let (lo, hi) = text.strip_range(0, end);
        (
            Subject::Text(Rc::clone(text), lo, hi),
            native_start == usize::MAX,
        )
    } else {
        let start = comment_start.take().unwrap_or_else(Value::none);
        let is_max = equals(interp, &start, &Value::int(MAXSIZE))?;
        let start = if is_max { Value::none() } else { start };
        let sliced = crate::builtin_modules::operator::getitem_value(
            interp,
            line.clone(),
            crate::interpreter::make_slice_value(None, Some(start), None),
        )?;
        let value = strip(interp, &sliced)?;
        (Subject::of(value), is_max)
    };

    if subject.is_empty(interp)? {
        let empty_lines = attr(interp, this, "_empty_lines_in_values")?;
        if truthy(interp, &empty_lines)? {
            // add empty line to the value, but only if there was no comment
            // on the line
            if comment_is_none && !st.cursect.is_none() && truthy(interp, &st.optname)? {
                let current = getitem(interp, &st.cursect, &st.optname)?;
                if !current.is_none() {
                    let current = getitem(interp, &st.cursect, &st.optname)?;
                    list_append(interp, &current, Value::string(""))?;
                }
            }
        } else {
            // empty line marks end of value
            st.indent_level = Value::int(MAXSIZE);
        }
        return Ok(());
    }

    // continuation line?
    let nonspace = attr(interp, this, "NONSPACECRE")?;
    let cur_indent_level = match &text {
        Some(text) if is_stock(&nonspace, |g| &g.nonspacecre) => {
            Value::int(scan::search_nonspace(&text.cps).unwrap_or(0) as i64)
        }
        _ => {
            let found = call_method(interp, &nonspace, "search", std::slice::from_ref(&line))?;
            if truthy(interp, &found)? {
                call_method(interp, &found, "start", &[])?
            } else {
                Value::int(0)
            }
        }
    };
    if !st.cursect.is_none()
        && truthy(interp, &st.optname)?
        && greater(interp, &cur_indent_level, &st.indent_level)?
    {
        let current = getitem(interp, &st.cursect, &st.optname)?;
        return list_append(interp, &current, subject.value());
    }

    // a section header or option header?
    st.indent_level = cur_indent_level;
    let sectcre = attr(interp, this, "SECTCRE")?;
    let header = match &subject {
        Subject::Text(text, lo, hi) if is_stock(&sectcre, |g| &g.sectcre) => {
            scan::match_section(&text.cps[*lo..*hi]).map(|(a, b)| text.slice(lo + a, lo + b))
        }
        _ => {
            let mo = call_method(interp, &sectcre, "match", &[subject.value()])?;
            if truthy(interp, &mo)? {
                Some(call_method(
                    interp,
                    &mo,
                    "group",
                    &[Value::string("header")],
                )?)
            } else {
                None
            }
        }
    };
    if let Some(sectname) = header {
        st.sectname = sectname.clone();
        let sections = attr(interp, this, "_sections")?;
        if contains(interp, &sections, &sectname)? {
            let strict = attr(interp, this, "_strict")?;
            if truthy(interp, &strict)? && contains(interp, &st.elements_added, &sectname)? {
                return Err(raise_global(
                    interp,
                    generation,
                    "DuplicateSectionError",
                    &[sectname, fpname.clone(), lineno_value],
                ));
            }
            let sections = attr(interp, this, "_sections")?;
            st.cursect = getitem(interp, &sections, &sectname)?;
            set_add(interp, &st.elements_added, sectname)?;
        } else {
            let default_section = attr(interp, this, "default_section")?;
            if equals(interp, &sectname, &default_section)? {
                st.cursect = attr(interp, this, "_defaults")?;
            } else {
                let fresh = new_section_dict(interp, this)?;
                st.cursect = fresh.clone();
                let sections = attr(interp, this, "_sections")?;
                setitem(interp, &sections, sectname.clone(), fresh)?;
                let proxy_class = generation.global("SectionProxy")?;
                let proxy = call(interp, proxy_class, &[this.clone(), sectname.clone()])?;
                let proxies = attr(interp, this, "_proxies")?;
                setitem(interp, &proxies, sectname.clone(), proxy)?;
                set_add(interp, &st.elements_added, sectname)?;
            }
        }
        // So sections can't start with a continuation line
        st.optname = Value::none();
        return Ok(());
    }

    // no section header in the file?
    if st.cursect.is_none() {
        return Err(raise_global(
            interp,
            generation,
            "MissingSectionHeaderError",
            &[fpname.clone(), lineno_value, line],
        ));
    }

    // an option line?
    let optcre = attr(interp, this, "_optcre")?;
    let groups = match (&subject, option_pattern(&optcre)) {
        (Subject::Text(text, lo, hi), Some((delimiters, nv))) => {
            scan::match_option(&text.cps[*lo..*hi], &delimiters, nv).map(|m| {
                let at = |span: Option<(usize, usize)>| {
                    span.map_or_else(Value::none, |(a, b)| text.slice(lo + a, lo + b))
                };
                (text.slice(*lo, lo + m.option_end), at(m.value))
            })
        }
        _ => {
            let mo = call_method(interp, &optcre, "match", &[subject.value()])?;
            if truthy(interp, &mo)? {
                let triple = call_method(
                    interp,
                    &mo,
                    "group",
                    &[
                        Value::string("option"),
                        Value::string("vi"),
                        Value::string("value"),
                    ],
                )?;
                let (option, _vi, value) = unpack3(interp, &triple)?;
                Some((option, value))
            } else {
                None
            }
        }
    };
    let Some((raw_optname, optval)) = groups else {
        // a non-fatal parsing error occurred. set up the exception but keep
        // going. the exception will be raised at the end of the file and
        // will contain a list of all bogus lines
        st.e = call_handle_error(interp, this, st.e.clone(), fpname, &lineno_value, &line)?;
        return Ok(());
    };
    st.optname = raw_optname.clone();
    if !truthy(interp, &raw_optname)? {
        st.e = call_handle_error(interp, this, st.e.clone(), fpname, &lineno_value, &line)?;
    }
    let stripped = rstrip(interp, &raw_optname)?;
    let optname = optionxform(interp, this, stripped)?;
    st.optname = optname.clone();
    let strict = attr(interp, this, "_strict")?;
    let pair = Value::tuple(vec![st.sectname.clone(), optname.clone()]);
    if truthy(interp, &strict)? && contains(interp, &st.elements_added, &pair)? {
        return Err(raise_global(
            interp,
            generation,
            "DuplicateOptionError",
            &[st.sectname.clone(), optname, fpname.clone(), lineno_value],
        ));
    }
    set_add(interp, &st.elements_added, pair)?;
    // This check is fine because the OPTCRE cannot match if it would set
    // optval to None
    if optval.is_none() {
        // valueless option handling
        setitem(interp, &st.cursect, optname, Value::none())
    } else {
        let optval = strip(interp, &optval)?;
        setitem(interp, &st.cursect, optname, Value::list(vec![optval]))
    }
}

/// `self._join_multiline_values()`.
fn call_join(interp: &mut Interpreter, this: &Value) -> Result<()> {
    match resolve(interp, this, "_join_multiline_values")? {
        Resolved::Native(Id::JoinMultilineValues) => join_impl(interp, this),
        other => {
            let callee = callable(interp, this, "_join_multiline_values", other)?;
            call(interp, callee, &[])?;
            Ok(())
        }
    }
}

/// `RawConfigParser._join_multiline_values(self)`.
pub(super) fn join_impl(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let default_section = attr(interp, this, "default_section")?;
    let defaults = attr(interp, this, "_defaults")?;
    let sections = attr(interp, this, "_sections")?;
    let mut all = Items::of(interp, &sections)?;
    join_section(interp, this, &generation, &default_section, &defaults)?;
    while let Some((section, options)) = all.next(interp)? {
        join_section(interp, this, &generation, &section, &options)?;
    }
    Ok(())
}

/// `for name, val in options.items(): ...` of `_join_multiline_values`.
fn join_section(
    interp: &mut Interpreter,
    this: &Value,
    generation: &Generation,
    section: &Value,
    options: &Value,
) -> Result<()> {
    let interpolation = attr(interp, this, "_interpolation")?;
    let mut entries = if before_read_callee(interp, &interpolation)?.is_none() {
        Items::of(interp, options)?
    } else {
        Items::live(interp, options)?
    };
    while let Some((name, val)) = entries.next(interp)? {
        let val = if is_list(interp, generation, &val)? {
            let joined = join(interp, "\n", &val)?;
            rstrip(interp, &joined)?
        } else {
            val
        };
        let interpolation = attr(interp, this, "_interpolation")?;
        let val = match before_read_callee(interp, &interpolation)? {
            None => val,
            Some(callee) => call(
                interp,
                callee,
                &[this.clone(), section.clone(), name.clone(), val],
            )?,
        };
        setitem(interp, options, name, val)?;
    }
    Ok(())
}
