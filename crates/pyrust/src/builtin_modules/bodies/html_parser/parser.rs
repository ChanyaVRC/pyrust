//! `html.parser.HTMLParser` — CPython 3.12.3's `Lib/html/parser.py`, line by
//! line.
//!
//! The parser state lives in the instance attributes the source uses
//! (`rawdata`, `cdata_elem`, `interesting`, `lasttag`, `convert_charrefs`,
//! `_HTMLParser__starttag_text`, `lineno`, `offset`), each read and written
//! where the source reads and writes it, and every `self.<method>(...)` call
//! goes back through `self`.  The regular expressions are matched natively
//! (`scan.rs`); `self.interesting` stays the compiled pattern the source
//! stores, and is only searched through Python when it is not one of the
//! patterns this module created.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::dispatch::{self, Generation, Id};
use super::markup::{
    self, call_self, call_self_pos, find, rawdata, self_updatepos, sl, startswith, text_source,
};
use super::scan;
use super::support::{
    assertion_error, attr, builtin, call, call_method, contains, global, lower, lower_value,
    not_equals, position, regex_pos, set_attr, truthy,
};
use super::text::{RawScope, Text, match_pos, start_index, strip};

/// `_HTMLParser__starttag_text`, the mangled `self.__starttag_text`.
pub(crate) const STARTTAG_TEXT: &str = "_HTMLParser__starttag_text";

fn generation(this: &Value) -> Result<Rc<Generation>> {
    dispatch::html_parser_generation(this)
        .ok_or_else(|| PyError::runtime("html.parser: module not initialised".to_string()))
}

fn arg(args: &[Value], k: usize) -> Value {
    args.get(k).cloned().unwrap_or_else(Value::none)
}

/// Run the native `HTMLParser` method `id` with positional `args`.
pub(crate) fn run_native(
    interp: &mut Interpreter,
    this: &Value,
    id: Id,
    args: &[Value],
) -> Result<Value> {
    let none = |r: Result<()>| r.map(|()| Value::none());
    match id {
        Id::Init => none(init(interp, this, arg(args, 0))),
        Id::Reset => none(reset(interp, this)),
        Id::Feed => none(feed(interp, this, &arg(args, 0))),
        Id::Close => none(close(interp, this)),
        Id::GetStarttagText => attr(interp, this, STARTTAG_TEXT),
        Id::SetCdataMode => none(set_cdata_mode(interp, this, &arg(args, 0))),
        Id::ClearCdataMode => none(clear_cdata_mode(interp, this)),
        Id::Goahead => none(goahead(interp, this, &arg(args, 0))),
        Id::ParseHtmlDeclaration => parse_html_declaration(interp, this, &arg(args, 0)),
        Id::ParseBogusComment => {
            let report = args.get(1).cloned().unwrap_or_else(|| Value::int(1));
            parse_bogus_comment(interp, this, &arg(args, 0), &report)
        }
        Id::ParsePi => parse_pi(interp, this, &arg(args, 0)),
        Id::ParseStarttag => parse_starttag(interp, this, &arg(args, 0)),
        Id::CheckForWholeStartTag => check_for_whole_start_tag(interp, this, &arg(args, 0)),
        Id::ParseEndtag => parse_endtag(interp, this, &arg(args, 0)),
        Id::HandleStartendtag => none(handle_startendtag(
            interp,
            this,
            &arg(args, 0),
            &arg(args, 1),
        )),
        _ => markup::run_native(interp, this, id, args),
    }
}

/// `super().<name of id>(*args)` from a method of `HTMLParser`.
fn super_call(interp: &mut Interpreter, this: &Value, id: Id, args: &[Value]) -> Result<Value> {
    let generation = generation(this)?;
    if let Some(native) = dispatch::resolve_super(this, &generation.class, id) {
        return markup::run_native(interp, this, native, args);
    }
    let class = Value::py_class(Rc::clone(&generation.class));
    let super_type = builtin(interp, "super")?;
    let proxy = call(interp, super_type, &[class, this.clone()])?;
    let method = attr(interp, &proxy, id.name())?;
    call(interp, method, args)
}

// ---------------------------------------------------------------------------
// The `cdata` patterns created by `set_cdata_mode`
// ---------------------------------------------------------------------------

/// How many `set_cdata_mode` patterns [`CDATA_PATTERNS`] remembers.
const CDATA_PATTERN_SLOTS: usize = 16;

// Per-interpreter state (`gil_local!`):
// (a) Why: `goahead` searches `self.interesting`, which `set_cdata_mode`
//     sets to `re.compile(r'</\s*%s\s*>' % elem, re.I)`; recognising those
//     pattern objects lets the search run natively.
// (b) A few recent `(pattern, elem)` pairs, oldest dropped first.  `re`
//     caches the same compiled patterns (one per element name), so this
//     pins nothing `re._cache` does not already hold.
pyrust_core::gil_local! {
    static CDATA_PATTERNS: RefCell<Vec<(Value, String)>> = const { RefCell::new(Vec::new()) };
}

fn remember_cdata_pattern(pattern: &Value, elem: &str) {
    CDATA_PATTERNS.with(|all| {
        let mut all = all.borrow_mut();
        if all.iter().any(|(p, _)| p.is_identical_to(pattern)) {
            return;
        }
        if all.len() == CDATA_PATTERN_SLOTS {
            all.remove(0);
        }
        all.push((pattern.clone(), elem.to_string()));
    });
}

fn cdata_pattern_elem(pattern: &Value) -> Option<String> {
    CDATA_PATTERNS.with(|all| {
        all.borrow()
            .iter()
            .find(|(p, _)| p.is_identical_to(pattern))
            .map(|(_, elem)| elem.clone())
    })
}

/// `self.interesting.search(rawdata, i)` -> `match.start()`.
fn search_interesting(
    interp: &mut Interpreter,
    generation: &Generation,
    interesting: &Value,
    raw: &Value,
    t: &Text<'_>,
    i: i64,
) -> Result<Option<i64>> {
    let from = match_pos(i, t.len());
    if interesting.is_identical_to(&generation.interesting_normal) {
        return Ok(t.find_either(b'&', b'<', from).map(|p| p as i64));
    }
    if let Some(elem) = cdata_pattern_elem(interesting) {
        return Ok(scan::cdata_end(t, &elem, from).map(|p| p as i64));
    }
    let found = call_method(interp, interesting, "search", &[raw.clone(), Value::int(i)])?;
    if !truthy(interp, &found)? {
        return Ok(None);
    }
    let start = call_method(interp, &found, "start", &[])?;
    Ok(Some(position(interp, &start)?))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `unescape(s)` through the module global (natively for `html.unescape`).
fn unescape(interp: &mut Interpreter, generation: &Generation, s: Value) -> Result<Value> {
    let function = global(&generation.module, "unescape")?;
    if function.is_identical_to(&generation.unescape) {
        return crate::builtin_modules::html::unescape_value(interp, &s);
    }
    call(interp, function, &[s])
}

/// `self.handle_data(data)`.
fn handle_data(interp: &mut Interpreter, this: &Value, data: &str) -> Result<()> {
    call_self(interp, this, Id::HandleData, &[Value::string(data)])?;
    Ok(())
}

/// `self.handle_data(unescape(data))`.
fn handle_data_unescaped(
    interp: &mut Interpreter,
    this: &Value,
    generation: &Generation,
    data: &str,
) -> Result<()> {
    let target = dispatch::resolve(interp, this, Id::HandleData)?;
    let text = unescape(interp, generation, Value::string(data))?;
    if let dispatch::Resolved::Python(callee) = target {
        call(interp, callee, &[text])?;
    }
    Ok(())
}

/// `self.convert_charrefs and not self.cdata_elem`.
fn converting(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let convert = attr(interp, this, "convert_charrefs")?;
    if !truthy(interp, &convert)? {
        return Ok(false);
    }
    let cdata = attr(interp, this, "cdata_elem")?;
    Ok(!truthy(interp, &cdata)?)
}

/// `self.handle_data(unescape(rawdata[a:b]))` when converting, else
/// `self.handle_data(rawdata[a:b])`.
fn handle_text(
    interp: &mut Interpreter,
    this: &Value,
    generation: &Generation,
    data: &str,
) -> Result<()> {
    if converting(interp, this)? {
        handle_data_unescaped(interp, this, generation, data)
    } else {
        handle_data(interp, this, data)
    }
}

// ---------------------------------------------------------------------------
// HTMLParser
// ---------------------------------------------------------------------------

/// `__init__(self, *, convert_charrefs=True)`.
pub(crate) fn init(interp: &mut Interpreter, this: &Value, convert_charrefs: Value) -> Result<()> {
    super_call(interp, this, Id::PbInit, &[])?;
    set_attr(interp, this, "convert_charrefs", convert_charrefs)?;
    call_self(interp, this, Id::Reset, &[])?;
    Ok(())
}

/// `reset(self)`.
pub(crate) fn reset(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let generation = generation(this)?;
    set_attr(interp, this, "rawdata", Value::string(""))?;
    set_attr(interp, this, "lasttag", Value::string("???"))?;
    let normal = global(&generation.module, "interesting_normal")?;
    set_attr(interp, this, "interesting", normal)?;
    set_attr(interp, this, "cdata_elem", Value::none())?;
    super_call(interp, this, Id::PbReset, &[])?;
    Ok(())
}

/// `feed(self, data)`.
pub(crate) fn feed(interp: &mut Interpreter, this: &Value, data: &Value) -> Result<()> {
    let raw = attr(interp, this, "rawdata")?;
    let joined = match (raw.as_str(), data.as_str()) {
        // `s + ''` and `'' + s` hand back the other operand itself.
        (Some(_), Some("")) => raw.clone(),
        (Some(""), Some(_)) => data.clone(),
        (Some(a), Some(b)) => {
            let mut s = String::with_capacity(a.len() + b.len());
            s.push_str(a);
            s.push_str(b);
            Value::string(s)
        }
        _ => interp.eval_binary(raw.clone(), BinaryOp::Add, data.clone())?,
    };
    set_attr(interp, this, "rawdata", joined)?;
    call_self(interp, this, Id::Goahead, &[Value::int(0)])?;
    Ok(())
}

/// `close(self)`.
pub(crate) fn close(interp: &mut Interpreter, this: &Value) -> Result<()> {
    call_self(interp, this, Id::Goahead, &[Value::int(1)])?;
    Ok(())
}

/// `set_cdata_mode(self, elem)`.
pub(crate) fn set_cdata_mode(interp: &mut Interpreter, this: &Value, elem: &Value) -> Result<()> {
    let generation = generation(this)?;
    let lowered = lower_value(interp, elem)?;
    set_attr(interp, this, "cdata_elem", lowered)?;
    let cdata = attr(interp, this, "cdata_elem")?;
    let source = match cdata.as_str() {
        Some(s) => Value::string(format!("</\\s*{s}\\s*>")),
        None => interp.eval_binary(Value::string("</\\s*%s\\s*>"), BinaryOp::Mod, cdata.clone())?,
    };
    let re = global(&generation.module, "re")?;
    let compile = attr(interp, &re, "compile")?;
    let flag = attr(interp, &re, "I")?;
    let pattern = call(interp, compile, &[source, flag])?;
    set_attr(interp, this, "interesting", pattern.clone())?;
    if let Some(s) = cdata.as_str()
        && scan::is_simple_cdata_elem(s)
    {
        remember_cdata_pattern(&pattern, s);
    }
    Ok(())
}

/// `clear_cdata_mode(self)`.
pub(crate) fn clear_cdata_mode(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let generation = generation(this)?;
    let normal = global(&generation.module, "interesting_normal")?;
    set_attr(interp, this, "interesting", normal)?;
    set_attr(interp, this, "cdata_elem", Value::none())
}

/// `goahead(self, end)`: handle data as far as reasonable.  May leave state
/// and data to be processed by a subsequent call.  If `end` is true, force
/// handling all data as if followed by EOF marker.
pub(crate) fn goahead(interp: &mut Interpreter, this: &Value, end: &Value) -> Result<()> {
    let generation = generation(this)?;
    let end = truthy(interp, end)?;
    rawdata!(interp, this => raw, src, t);
    let _scope = RawScope::enter(&raw, &t);
    let len = t.len();
    let n = t.n();
    let mut i: i64 = 0;
    while i < n {
        let j: i64;
        if converting(interp, this)? {
            let found = find(&t, b'<', i);
            if found < 0 {
                // if we can't find the next <, either we are at the end or
                // there's more text incoming.  If the latter is True, we
                // can't pass the text to handle_data in case we have a
                // charref cut in half at end.  Try to determine if this is
                // the case before proceeding by looking for an & near the
                // end and see if it's followed by a space or ;.
                let start = i.max(n - 34);
                let amppos = start_index(start, len).and_then(|s| t.rfind_byte(b'&', s, len));
                if let Some(amppos) = amppos
                    && !scan::has_space_or_semicolon(&t, amppos)
                {
                    break; // wait till we get all the text
                }
                j = n;
            } else {
                j = found;
            }
        } else {
            let interesting = attr(interp, this, "interesting")?;
            match search_interesting(interp, &generation, &interesting, &raw, &t, i)? {
                Some(start) => j = start,
                None => {
                    let cdata = attr(interp, this, "cdata_elem")?;
                    if truthy(interp, &cdata)? {
                        break;
                    }
                    j = n;
                }
            }
        }
        if i < j {
            handle_text(interp, this, &generation, sl(&t, i, j))?;
        }
        i = self_updatepos(interp, this, i, j)?;
        if i == n {
            break;
        }
        if startswith(&t, i, "<") {
            let id = if scan::starttagopen(&t, match_pos(i, len)) {
                // < + letter
                Some(Id::ParseStarttag)
            } else if startswith(&t, i, "</") {
                Some(Id::ParseEndtag)
            } else if startswith(&t, i, "<!--") {
                Some(Id::ParseComment)
            } else if startswith(&t, i, "<?") {
                Some(Id::ParsePi)
            } else if startswith(&t, i, "<!") {
                Some(Id::ParseHtmlDeclaration)
            } else {
                None
            };
            let mut k = match id {
                Some(id) => call_self_pos(interp, this, id, &[Value::int(i)])?.0,
                None if i + 1 < n => {
                    handle_data(interp, this, "<")?;
                    i + 1
                }
                None => break,
            };
            if k < 0 {
                if !end {
                    break;
                }
                k = find(&t, b'>', i + 1);
                if k < 0 {
                    k = find(&t, b'<', i + 1);
                    if k < 0 {
                        k = i + 1;
                    }
                } else {
                    k += 1;
                }
                handle_text(interp, this, &generation, sl(&t, i, k))?;
            }
            i = self_updatepos(interp, this, i, k)?;
        } else if startswith(&t, i, "&#") {
            if let Some(((a, b), m_end)) = scan::charref(&t, match_pos(i, len)) {
                let name = Value::string(t.slice(a, b));
                call_self(interp, this, Id::HandleCharref, &[name])?;
                let mut k = m_end as i64;
                if !startswith(&t, k - 1, ";") {
                    k -= 1;
                }
                i = self_updatepos(interp, this, i, k)?;
                continue;
            }
            if sl(&t, i, n).contains(';') {
                // bail by consuming &#
                handle_data(interp, this, sl(&t, i, i + 2))?;
                i = self_updatepos(interp, this, i, i + 2)?;
            }
            break;
        } else if startswith(&t, i, "&") {
            if let Some(((a, b), m_end)) = scan::entityref(&t, match_pos(i, len)) {
                let name = Value::string(t.slice(a, b));
                call_self(interp, this, Id::HandleEntityref, &[name])?;
                let mut k = m_end as i64;
                if !startswith(&t, k - 1, ";") {
                    k -= 1;
                }
                i = self_updatepos(interp, this, i, k)?;
                continue;
            }
            let m = match_pos(i, len);
            if scan::incomplete(&t, m) {
                // match.group() will contain at least 2 chars
                if end && t.slice(m, m + 2) == sl(&t, i, n) {
                    i = self_updatepos(interp, this, i, i + 1)?;
                }
                // incomplete
                break;
            } else if i + 1 < n {
                // not the end of the buffer, and can't be confused with some
                // other construct
                handle_data(interp, this, "&")?;
                i = self_updatepos(interp, this, i, i + 1)?;
            } else {
                break;
            }
        } else {
            return Err(assertion_error("interesting.search() lied"));
        }
    }
    // end while
    if end && i < n {
        let cdata = attr(interp, this, "cdata_elem")?;
        if !truthy(interp, &cdata)? {
            handle_text(interp, this, &generation, sl(&t, i, n))?;
            i = self_updatepos(interp, this, i, n)?;
        }
    }
    let rest = if i == 0 && raw.as_str().is_some() {
        raw.clone()
    } else {
        Value::string(sl(&t, i, n))
    };
    set_attr(interp, this, "rawdata", rest)
}

/// `rawdata[a:a+k].lower() == word` for an ASCII `word`.
fn lower_equals(interp: &mut Interpreter, text: &str, word: &str) -> Result<bool> {
    if text.is_ascii() {
        return Ok(text.eq_ignore_ascii_case(word));
    }
    let lowered = lower(interp, text)?;
    Ok(lowered.as_str() == Some(word))
}

/// `parse_html_declaration(self, i)`: parse html declarations, return length
/// or -1 if not terminated.
pub(crate) fn parse_html_declaration(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let i = position(interp, i_v)?;
    if sl(&t, i, i + 2) != "<!" {
        return Err(assertion_error(
            "unexpected call to parse_html_declaration()",
        ));
    }
    if sl(&t, i, i + 4) == "<!--" {
        // this case is actually already handled in goahead()
        return call_self(interp, this, Id::ParseComment, std::slice::from_ref(i_v));
    }
    if sl(&t, i, i + 3) == "<![" {
        return call_self(
            interp,
            this,
            Id::ParseMarkedSection,
            std::slice::from_ref(i_v),
        );
    }
    if lower_equals(interp, sl(&t, i, i + 9), "<!doctype")? {
        // find the closing >
        let gtpos = find(&t, b'>', i + 9);
        if gtpos == -1 {
            return Ok(Value::int(-1));
        }
        let decl = Value::string(sl(&t, i + 2, gtpos));
        call_self(interp, this, Id::HandleDecl, &[decl])?;
        return Ok(Value::int(gtpos + 1));
    }
    call_self(
        interp,
        this,
        Id::ParseBogusComment,
        std::slice::from_ref(i_v),
    )
}

/// `parse_bogus_comment(self, i, report=1)`: parse bogus comment, return
/// length or -1 if not terminated.
pub(crate) fn parse_bogus_comment(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    report: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let i = position(interp, i_v)?;
    if !matches!(sl(&t, i, i + 2), "<!" | "</") {
        return Err(assertion_error("unexpected call to parse_comment()"));
    }
    let pos = find(&t, b'>', i + 2);
    if pos == -1 {
        return Ok(Value::int(-1));
    }
    if truthy(interp, report)? {
        let data = Value::string(sl(&t, i + 2, pos));
        call_self(interp, this, Id::HandleComment, &[data])?;
    }
    Ok(Value::int(pos + 1))
}

/// `parse_pi(self, i)`: parse processing instr, return end or -1 if not
/// terminated.
pub(crate) fn parse_pi(interp: &mut Interpreter, this: &Value, i_v: &Value) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let i = position(interp, i_v)?;
    if sl(&t, i, i + 2) != "<?" {
        return Err(assertion_error("unexpected call to parse_pi()"));
    }
    let Some(j) = t.find_byte(b'>', match_pos(i + 2, t.len())) else {
        return Ok(Value::int(-1));
    };
    let data = Value::string(sl(&t, i + 2, j as i64));
    call_self(interp, this, Id::HandlePi, &[data])?;
    Ok(Value::int(j as i64 + 1))
}

/// `parse_starttag(self, i)`: handle starttag, return end or -1 if not
/// terminated.
pub(crate) fn parse_starttag(interp: &mut Interpreter, this: &Value, i_v: &Value) -> Result<Value> {
    set_attr(interp, this, STARTTAG_TEXT, Value::none())?;
    let (endpos, endpos_v) = call_self_pos(
        interp,
        this,
        Id::CheckForWholeStartTag,
        std::slice::from_ref(i_v),
    )?;
    if endpos < 0 {
        return Ok(endpos_v);
    }
    rawdata!(interp, this => raw, src, t);
    let len = t.len();
    let i = position(interp, i_v)?;
    set_attr(
        interp,
        this,
        STARTTAG_TEXT,
        Value::string(sl(&t, i, endpos)),
    )?;

    // Now parse the data between i+1 and j into a tag and attrs
    let start = match_pos(i + 1, len);
    let Some((name_end, after)) = scan::tagfind(&t, start) else {
        return Err(assertion_error("unexpected call to parse_starttag()"));
    };
    let mut k = after as i64;
    let tag = lower(interp, t.slice(start, name_end))?;
    set_attr(interp, this, "lasttag", tag.clone())?;
    let generation = generation(this)?;
    let mut attrs = Vec::new();
    while k < endpos {
        let Some(m) = scan::attrfind(&t, match_pos(k, len)) else {
            break;
        };
        let name = lower(interp, t.slice(m.name.0, m.name.1))?;
        let value = match m.value {
            None => Value::none(),
            Some((_, (a, b))) => {
                let mut v = t.slice(a, b);
                let first = v.as_bytes().first().copied();
                let last = v.as_bytes().last().copied();
                if matches!(first, Some(b'\'' | b'"')) && first == last {
                    // `attrvalue[1:-1]`
                    v = v.get(1..v.len() - 1).unwrap_or("");
                }
                if v.is_empty() {
                    Value::string("")
                } else {
                    unescape(interp, &generation, Value::string(v))?
                }
            }
        };
        attrs.push(Value::tuple(vec![name, value]));
        k = m.end as i64;
    }

    let end = strip(sl(&t, k, endpos));
    if end != ">" && end != "/>" {
        handle_data(interp, this, sl(&t, i, endpos))?;
        return Ok(endpos_v);
    }
    let attrs = Value::list(attrs);
    if end.ends_with("/>") {
        // XHTML-style empty tag: <span attr="value" />
        call_self(interp, this, Id::HandleStartendtag, &[tag, attrs])?;
    } else {
        call_self(interp, this, Id::HandleStarttag, &[tag.clone(), attrs])?;
        let elements = attr(interp, this, "CDATA_CONTENT_ELEMENTS")?;
        let tag_text = tag.as_str().unwrap_or_default().to_string();
        if contains(interp, &elements, &tag_text)? {
            call_self(interp, this, Id::SetCdataMode, &[tag])?;
        }
    }
    Ok(endpos_v)
}

/// `check_for_whole_start_tag(self, i)`: check to see if we have a complete
/// starttag; return end or -1 if incomplete.
pub(crate) fn check_for_whole_start_tag(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let i = regex_pos(interp, i_v)?;
    let Some(j) = scan::locate_starttag_end(&t, match_pos(i, t.len())) else {
        return Err(assertion_error("we should not get here!"));
    };
    let j = j as i64;
    let next = sl(&t, j, j + 1);
    let k = match next {
        ">" => j + 1,
        "/" => {
            if startswith(&t, j, "/>") {
                j + 2
            } else {
                // buffer boundary
                -1
            }
        }
        // end of input
        "" => -1,
        // end of input in or before attribute value, or we have the '/'
        // from a '/>' ending
        c if c.len() == 1 && (c.as_bytes()[0].is_ascii_alphabetic() || c == "=") => -1,
        _ if j > i => j,
        _ => i + 1,
    };
    Ok(Value::int(k))
}

/// `parse_endtag(self, i)`: parse endtag, return end or -1 if incomplete.
pub(crate) fn parse_endtag(interp: &mut Interpreter, this: &Value, i_v: &Value) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let len = t.len();
    let i = position(interp, i_v)?;
    if sl(&t, i, i + 2) != "</" {
        return Err(assertion_error("unexpected call to parse_endtag"));
    }
    let Some(gt) = t.find_byte(b'>', match_pos(i + 1, len)) else {
        return Ok(Value::int(-1));
    };
    let gtpos = gt as i64 + 1;
    let Some(((a, b), _)) = scan::endtagfind(&t, match_pos(i, len)) else {
        let cdata = attr(interp, this, "cdata_elem")?;
        if !cdata.is_none() {
            handle_data(interp, this, sl(&t, i, gtpos))?;
            return Ok(Value::int(gtpos));
        }
        // find the name: w3.org/TR/html5/tokenization.html#tag-name-state
        let start = match_pos(i + 2, len);
        let Some((name_end, after)) = scan::tagfind(&t, start) else {
            // w3.org/TR/html5/tokenization.html#end-tag-open-state
            if sl(&t, i, i + 3) == "</>" {
                return Ok(Value::int(i + 3));
            }
            return call_self(
                interp,
                this,
                Id::ParseBogusComment,
                std::slice::from_ref(i_v),
            );
        };
        let tagname = lower(interp, t.slice(start, name_end))?;
        // consume and ignore other stuff between the name and the >
        let gtpos = find(&t, b'>', after as i64);
        call_self(interp, this, Id::HandleEndtag, &[tagname])?;
        return Ok(Value::int(gtpos + 1));
    };

    let elem = lower(interp, t.slice(a, b))?; // script or style
    let cdata = attr(interp, this, "cdata_elem")?;
    if !cdata.is_none() {
        let cdata = attr(interp, this, "cdata_elem")?;
        if not_equals(interp, &elem, &cdata)? {
            handle_data(interp, this, sl(&t, i, gtpos))?;
            return Ok(Value::int(gtpos));
        }
    }
    call_self(interp, this, Id::HandleEndtag, &[elem])?;
    call_self(interp, this, Id::ClearCdataMode, &[])?;
    Ok(Value::int(gtpos))
}

/// `handle_startendtag(self, tag, attrs)`: finish processing of start+end
/// tag: `<tag.../>`.
pub(crate) fn handle_startendtag(
    interp: &mut Interpreter,
    this: &Value,
    tag: &Value,
    attrs: &Value,
) -> Result<()> {
    call_self(
        interp,
        this,
        Id::HandleStarttag,
        &[tag.clone(), attrs.clone()],
    )?;
    call_self(interp, this, Id::HandleEndtag, std::slice::from_ref(tag))?;
    Ok(())
}
