//! `_markupbase.ParserBase` — CPython 3.12.3's `Lib/_markupbase.py`, line by
//! line.
//!
//! Positions are the Python ints the source passes around (they reach and
//! come back from overridable methods), every `self.<method>(...)` goes back
//! through `self` ([`call_self`]) and every `self.<attribute>` is read when
//! the source reads it.

use std::borrow::Cow;

use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, value_type_name_str};
use crate::value::Value;

use super::dispatch::{self, Id, Resolved};
use super::parser;
use super::scan;
use super::support::{
    add, assertion_error, attr, call, equals, ge, position, regex_pos, repr_str, set_attr, str_of,
    sub, truthy, unpack_pair,
};
use super::text::{Text, match_pos, slice_bounds, start_index};

/// The `str` behind `rawdata` (borrowed for an exact `str`).
pub(crate) fn text_source(value: &Value) -> Result<Cow<'_, str>> {
    if let Some(s) = value.as_str() {
        return Ok(Cow::Borrowed(s));
    }
    if let Some(s) = str_of(value) {
        return Ok(Cow::Owned(s));
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "expected string or bytes-like object, got '{}'",
            value_type_name_str(value)
        ),
    ))
}

/// `rawdata[a:b]` with Python slice semantics.
pub(crate) fn sl<'a>(t: &Text<'a>, a: i64, b: i64) -> &'a str {
    let (a, b) = slice_bounds(a, b, t.len());
    t.slice(a, b)
}

/// `rawdata.startswith(prefix, i)`.
pub(crate) fn startswith(t: &Text<'_>, i: i64, prefix: &str) -> bool {
    start_index(i, t.len()).is_some_and(|s| t.starts_with(s, prefix))
}

/// `rawdata.find(c, i)` for an ASCII `c`.
pub(crate) fn find(t: &Text<'_>, c: u8, i: i64) -> i64 {
    start_index(i, t.len())
        .and_then(|s| t.find_byte(c, s))
        .map_or(-1, |p| p as i64)
}

/// `rawdata[j]` (an `IndexError` outside the string).
fn char_at<'a>(t: &Text<'a>, j: i64) -> Result<&'a str> {
    let n = t.n();
    let k = if j < 0 { j + n } else { j };
    if k < 0 || k >= n {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    }
    Ok(t.slice(k as usize, k as usize + 1))
}

fn is_space_str(c: &str) -> bool {
    !c.is_empty() && super::text::strip(c).is_empty()
}

/// `self.<method>(*args)`: natively while no subclass or instance attribute
/// shadows the native method.
pub(crate) fn call_self(
    interp: &mut Interpreter,
    this: &Value,
    id: Id,
    args: &[Value],
) -> Result<Value> {
    match dispatch::resolve(interp, this, id)? {
        Resolved::Native(native) => run_native(interp, this, native, args),
        Resolved::Python(callee) => call(interp, callee, args),
    }
}

/// `self.<method>(*args)` returning a position.
pub(crate) fn call_self_pos(
    interp: &mut Interpreter,
    this: &Value,
    id: Id,
    args: &[Value],
) -> Result<(i64, Value)> {
    let value = call_self(interp, this, id, args)?;
    Ok((position(interp, &value)?, value))
}

fn arg(args: &[Value], k: usize) -> Value {
    args.get(k).cloned().unwrap_or_else(Value::none)
}

fn arg_or(args: &[Value], k: usize, dflt: i64) -> Value {
    args.get(k).cloned().unwrap_or_else(|| Value::int(dflt))
}

/// Run the native method `id` with positional `args` (`self` excluded).
pub(crate) fn run_native(
    interp: &mut Interpreter,
    this: &Value,
    id: Id,
    args: &[Value],
) -> Result<Value> {
    let a0 = || arg(args, 0);
    let a1 = || arg(args, 1);
    match id {
        Id::PbInit => {
            init(interp, this)?;
            Ok(Value::none())
        }
        Id::PbReset => {
            reset(interp, this)?;
            Ok(Value::none())
        }
        Id::Getpos => getpos(interp, this),
        Id::Updatepos => updatepos(interp, this, &a0(), &a1()),
        Id::ParseDeclaration => parse_declaration(interp, this, &a0()),
        Id::ParseMarkedSection => parse_marked_section(interp, this, &a0(), &arg_or(args, 1, 1)),
        Id::ParseComment => parse_comment(interp, this, &a0(), &arg_or(args, 1, 1)),
        Id::ParseDoctypeSubset => parse_doctype_subset(interp, this, &a0(), &a1()),
        Id::ParseDoctypeElement => parse_doctype_element(interp, this, &a0(), &a1()),
        Id::ParseDoctypeAttlist => parse_doctype_attlist(interp, this, &a0(), &a1()),
        Id::ParseDoctypeNotation => parse_doctype_notation(interp, this, &a0(), &a1()),
        Id::ParseDoctypeEntity => parse_doctype_entity(interp, this, &a0(), &a1()),
        Id::ScanName => scan_name(interp, this, &a0(), &a1()),
        Id::PbUnknownDecl
        | Id::HandleStarttag
        | Id::HandleEndtag
        | Id::HandleCharref
        | Id::HandleEntityref
        | Id::HandleData
        | Id::HandleComment
        | Id::HandleDecl
        | Id::HandlePi
        | Id::UnknownDecl => Ok(Value::none()),
        _ => parser::run_native(interp, this, id, args),
    }
}

/// `self.rawdata` and its text.
macro_rules! rawdata {
    ($interp:expr, $this:expr => $raw:ident, $src:ident, $t:ident) => {
        let $raw = attr($interp, $this, "rawdata")?;
        let $src = text_source(&$raw)?;
        let $t = Text::of(&$raw, &$src);
    };
}
pub(crate) use rawdata;

// ---------------------------------------------------------------------------
// ParserBase
// ---------------------------------------------------------------------------

/// `__init__(self)`.
pub(crate) fn init(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let class = attr(interp, this, "__class__")?;
    if let Some(generation) = dispatch::markupbase_generation(this) {
        let base = super::support::global(&generation.module, "ParserBase")?;
        if class.is_identical_to(&base) {
            return Err(PyError::named(
                "RuntimeError",
                "_markupbase.ParserBase must be subclassed".to_string(),
            ));
        }
    }
    Ok(())
}

/// `reset(self)`.
pub(crate) fn reset(interp: &mut Interpreter, this: &Value) -> Result<()> {
    set_attr(interp, this, "lineno", Value::int(1))?;
    set_attr(interp, this, "offset", Value::int(0))
}

/// `getpos(self)`.
pub(crate) fn getpos(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let lineno = attr(interp, this, "lineno")?;
    let offset = attr(interp, this, "offset")?;
    Ok(Value::tuple(vec![lineno, offset]))
}

/// `updatepos(self, i, j)`.
pub(crate) fn updatepos(
    interp: &mut Interpreter,
    this: &Value,
    i: &Value,
    j: &Value,
) -> Result<Value> {
    if ge(interp, i, j)? {
        return Ok(j.clone());
    }
    rawdata!(interp, this => raw, src, t);
    let (a, b) = slice_bounds(position(interp, i)?, position(interp, j)?, t.len());
    let nlines = t.count_byte(b'\n', a, b);
    if nlines > 0 {
        let lineno = attr(interp, this, "lineno")?;
        let lineno = add(interp, &lineno, &Value::int(nlines as i64))?;
        set_attr(interp, this, "lineno", lineno)?;
        let pos = t.rfind_byte(b'\n', a, b).unwrap_or(a);
        let offset = sub(interp, j, &Value::int(pos as i64 + 1))?;
        set_attr(interp, this, "offset", offset)?;
    } else {
        let offset = attr(interp, this, "offset")?;
        let offset = add(interp, &offset, j)?;
        let offset = sub(interp, &offset, i)?;
        set_attr(interp, this, "offset", offset)?;
    }
    Ok(j.clone())
}

/// `self.updatepos(i, j)` from native code.
pub(crate) fn self_updatepos(
    interp: &mut Interpreter,
    this: &Value,
    i: i64,
    j: i64,
) -> Result<i64> {
    let (k, _) = call_self_pos(interp, this, Id::Updatepos, &[Value::int(i), Value::int(j)])?;
    Ok(k)
}

/// `self._scan_name(i, declstartpos)` -> `(name, j)`.
fn self_scan_name(
    interp: &mut Interpreter,
    this: &Value,
    i: i64,
    declstartpos: &Value,
) -> Result<(Value, i64, Value)> {
    let pair = call_self(
        interp,
        this,
        Id::ScanName,
        &[Value::int(i), declstartpos.clone()],
    )?;
    let (name, j) = unpack_pair(interp, &pair)?;
    Ok((name, position(interp, &j)?, j))
}

/// `name in {...}` for the sets of strings the source tests against.
fn name_in(name: &Value, set: &[&str]) -> bool {
    name.as_str().is_some_and(|s| set.contains(&s))
}

/// `parse_declaration(self, i)`.
pub(crate) fn parse_declaration(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let i = position(interp, i_v)?;
    let mut j = i + 2;
    if sl(&t, i, j) != "<!" {
        return Err(assertion_error("unexpected call to parse_declaration"));
    }
    if sl(&t, j, j + 1) == ">" {
        // the empty comment <!>
        return Ok(Value::int(j + 1));
    }
    if matches!(sl(&t, j, j + 1), "-" | "") {
        // Start of comment followed by buffer boundary, or just a buffer
        // boundary.
        return Ok(Value::int(-1));
    }
    let n = t.n();
    if sl(&t, j, j + 2) == "--" {
        return call_self(interp, this, Id::ParseComment, std::slice::from_ref(i_v));
    }
    if char_at(&t, j)? == "[" {
        return call_self(
            interp,
            this,
            Id::ParseMarkedSection,
            std::slice::from_ref(i_v),
        );
    }
    let (decltype, jj, j_v) = self_scan_name(interp, this, j, i_v)?;
    j = jj;
    if j < 0 {
        return Ok(j_v);
    }
    let is_doctype = equals(interp, &decltype, &Value::string("doctype"))?;
    if is_doctype {
        set_attr(interp, this, "_decl_otherchars", Value::string(""))?;
    }
    while j < n {
        let c = char_at(&t, j)?;
        if c == ">" {
            // end of declaration syntax
            let data = Value::string(sl(&t, i + 2, j));
            if is_doctype {
                call_self(interp, this, Id::HandleDecl, &[data])?;
            } else {
                call_self(interp, this, Id::PbUnknownDecl, &[data])?;
            }
            return Ok(Value::int(j + 1));
        }
        if c == "\"" || c == "'" {
            match scan::declstringlit(&t, match_pos(j, t.len())) {
                Some(end) => j = end as i64,
                None => return Ok(Value::int(-1)), // incomplete
            }
        } else if c.bytes().all(|b| b.is_ascii_alphabetic()) {
            j = self_scan_name(interp, this, j, i_v)?.1;
        } else if other_char(interp, this, c)? {
            j += 1;
        } else if c == "[" {
            if is_doctype {
                j = call_self_pos(
                    interp,
                    this,
                    Id::ParseDoctypeSubset,
                    &[Value::int(j + 1), i_v.clone()],
                )?
                .0;
            } else if name_in(&decltype, &["attlist", "linktype", "link", "element"]) {
                let text = super::support::str_of(&decltype).unwrap_or_default();
                return Err(assertion_error(format!(
                    "unsupported '[' char in {text} declaration"
                )));
            } else {
                return Err(assertion_error("unexpected '[' char in declaration"));
            }
        } else {
            return Err(assertion_error(format!(
                "unexpected {} char in declaration",
                repr_str(c)
            )));
        }
        if j < 0 {
            return Ok(Value::int(j));
        }
    }
    Ok(Value::int(-1)) // incomplete
}

/// `c in self._decl_otherchars`.
fn other_char(interp: &mut Interpreter, this: &Value, c: &str) -> Result<bool> {
    let chars = attr(interp, this, "_decl_otherchars")?;
    if let Some(s) = chars.as_str() {
        return Ok(s.contains(c));
    }
    crate::builtin_modules::mp_rt::py_contains(interp, chars, Value::string(c))
}

/// `parse_marked_section(self, i, report=1)`.
pub(crate) fn parse_marked_section(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    report: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let i = position(interp, i_v)?;
    if sl(&t, i, i + 3) != "<![" {
        return Err(assertion_error("unexpected call to parse_marked_section()"));
    }
    let (sect_name, j, j_v) = self_scan_name(interp, this, i + 3, i_v)?;
    if j < 0 {
        return Ok(j_v);
    }
    let from = match_pos(i + 3, t.len());
    let found = if name_in(
        &sect_name,
        &["temp", "cdata", "ignore", "include", "rcdata"],
    ) {
        // look for standard ]]> ending
        scan::marked_section_close(&t, from)
    } else if name_in(&sect_name, &["if", "else", "endif"]) {
        // look for MS Office ]> ending
        scan::ms_marked_section_close(&t, from)
    } else {
        return Err(assertion_error(format!(
            "unknown status keyword {} in marked section",
            repr_str(sl(&t, i + 3, j))
        )));
    };
    let Some((start, end)) = found else {
        return Ok(Value::int(-1));
    };
    if truthy(interp, report)? {
        let data = Value::string(sl(&t, i + 3, start as i64));
        call_self(interp, this, Id::PbUnknownDecl, &[data])?;
    }
    Ok(Value::int(end as i64))
}

/// `parse_comment(self, i, report=1)`.
pub(crate) fn parse_comment(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    report: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let i = position(interp, i_v)?;
    if sl(&t, i, i + 4) != "<!--" {
        return Err(assertion_error("unexpected call to parse_comment()"));
    }
    let Some((start, end)) = scan::comment_close(&t, match_pos(i + 4, t.len())) else {
        return Ok(Value::int(-1));
    };
    if truthy(interp, report)? {
        let data = Value::string(sl(&t, i + 4, start as i64));
        call_self(interp, this, Id::HandleComment, &[data])?;
    }
    Ok(Value::int(end as i64))
}

/// `_parse_doctype_subset(self, i, declstartpos)`.
pub(crate) fn parse_doctype_subset(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    declstartpos: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let n = t.n();
    let mut j = position(interp, i_v)?;
    while j < n {
        let c = char_at(&t, j)?;
        if c == "<" {
            let s = sl(&t, j, j + 2);
            if s == "<" {
                // end of buffer; incomplete
                return Ok(Value::int(-1));
            }
            if s != "<!" {
                call_self(
                    interp,
                    this,
                    Id::Updatepos,
                    &[declstartpos.clone(), Value::int(j + 1)],
                )?;
                return Err(assertion_error(format!(
                    "unexpected char in internal subset (in {})",
                    repr_str(s)
                )));
            }
            if j + 2 == n || j + 4 > n {
                // end of buffer; incomplete
                return Ok(Value::int(-1));
            }
            if sl(&t, j, j + 4) == "<!--" {
                let (k, k_v) = call_self_pos(
                    interp,
                    this,
                    Id::ParseComment,
                    &[Value::int(j), Value::int(0)],
                )?;
                if k < 0 {
                    return Ok(k_v);
                }
                j = k;
                continue;
            }
            let (name, k, _) = self_scan_name(interp, this, j + 2, declstartpos)?;
            j = k;
            if j == -1 {
                return Ok(Value::int(-1));
            }
            let id = match name.as_str() {
                Some("attlist") => Id::ParseDoctypeAttlist,
                Some("element") => Id::ParseDoctypeElement,
                Some("entity") => Id::ParseDoctypeEntity,
                Some("notation") => Id::ParseDoctypeNotation,
                _ => {
                    call_self(
                        interp,
                        this,
                        Id::Updatepos,
                        &[declstartpos.clone(), Value::int(j + 2)],
                    )?;
                    let shown = super::support::repr_value(interp, &name)?;
                    return Err(assertion_error(format!(
                        "unknown declaration {shown} in internal subset"
                    )));
                }
            };
            // handle the individual names
            let (k, k_v) = call_self_pos(interp, this, id, &[Value::int(j), declstartpos.clone()])?;
            if k < 0 {
                return Ok(k_v);
            }
            j = k;
        } else if c == "%" {
            // parameter entity reference
            if j + 1 == n {
                // end of buffer; incomplete
                return Ok(Value::int(-1));
            }
            let (_, k, k_v) = self_scan_name(interp, this, j + 1, declstartpos)?;
            if k < 0 {
                return Ok(k_v);
            }
            j = k;
            if char_at(&t, j)? == ";" {
                j += 1;
            }
        } else if c == "]" {
            j += 1;
            while j < n && is_space_str(char_at(&t, j)?) {
                j += 1;
            }
            if j < n {
                if char_at(&t, j)? == ">" {
                    return Ok(Value::int(j));
                }
                call_self(
                    interp,
                    this,
                    Id::Updatepos,
                    &[declstartpos.clone(), Value::int(j)],
                )?;
                return Err(assertion_error("unexpected char after internal subset"));
            }
            return Ok(Value::int(-1));
        } else if is_space_str(c) {
            j += 1;
        } else {
            call_self(
                interp,
                this,
                Id::Updatepos,
                &[declstartpos.clone(), Value::int(j)],
            )?;
            return Err(assertion_error(format!(
                "unexpected char {} in internal subset",
                repr_str(c)
            )));
        }
    }
    // end of buffer reached
    Ok(Value::int(-1))
}

/// `_parse_doctype_element(self, i, declstartpos)`.
pub(crate) fn parse_doctype_element(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    declstartpos: &Value,
) -> Result<Value> {
    let i = position(interp, i_v)?;
    let (_, j, _) = self_scan_name(interp, this, i, declstartpos)?;
    if j == -1 {
        return Ok(Value::int(-1));
    }
    rawdata!(interp, this => raw, src, t);
    // style content model; just skip until '>'
    if sl(&t, j, t.n()).contains('>') {
        return Ok(Value::int(find(&t, b'>', j) + 1));
    }
    Ok(Value::int(-1))
}

/// `_parse_doctype_attlist(self, i, declstartpos)`.
pub(crate) fn parse_doctype_attlist(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    declstartpos: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let n = t.n();
    let i = position(interp, i_v)?;
    let (_, mut j, _) = self_scan_name(interp, this, i, declstartpos)?;
    let mut c = sl(&t, j, j + 1);
    if c.is_empty() {
        return Ok(Value::int(-1));
    }
    if c == ">" {
        return Ok(Value::int(j + 1));
    }
    loop {
        // scan a series of attribute descriptions; simplified:
        //   name type [value] [#constraint]
        let (_, k, k_v) = self_scan_name(interp, this, j, declstartpos)?;
        if k < 0 {
            return Ok(k_v);
        }
        j = k;
        c = sl(&t, j, j + 1);
        if c.is_empty() {
            return Ok(Value::int(-1));
        }
        if c == "(" {
            // an enumerated type; look for ')'
            if sl(&t, j, n).contains(')') {
                j = find(&t, b')', j) + 1;
            } else {
                return Ok(Value::int(-1));
            }
            while is_space_str(sl(&t, j, j + 1)) {
                j += 1;
            }
            if sl(&t, j, n).is_empty() {
                // end of buffer, incomplete
                return Ok(Value::int(-1));
            }
        } else {
            j = self_scan_name(interp, this, j, declstartpos)?.1;
        }
        c = sl(&t, j, j + 1);
        if c.is_empty() {
            return Ok(Value::int(-1));
        }
        if c == "'" || c == "\"" {
            match scan::declstringlit(&t, match_pos(j, t.len())) {
                Some(end) => j = end as i64,
                None => return Ok(Value::int(-1)),
            }
            c = sl(&t, j, j + 1);
            if c.is_empty() {
                return Ok(Value::int(-1));
            }
        }
        if c == "#" {
            if sl(&t, j, n) == "#" {
                // end of buffer
                return Ok(Value::int(-1));
            }
            let (_, k, k_v) = self_scan_name(interp, this, j + 1, declstartpos)?;
            if k < 0 {
                return Ok(k_v);
            }
            j = k;
            c = sl(&t, j, j + 1);
            if c.is_empty() {
                return Ok(Value::int(-1));
            }
        }
        if c == ">" {
            // all done
            return Ok(Value::int(j + 1));
        }
    }
}

/// `_parse_doctype_notation(self, i, declstartpos)`.
pub(crate) fn parse_doctype_notation(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    declstartpos: &Value,
) -> Result<Value> {
    let i = position(interp, i_v)?;
    let (_, mut j, j_v) = self_scan_name(interp, this, i, declstartpos)?;
    if j < 0 {
        return Ok(j_v);
    }
    rawdata!(interp, this => raw, src, t);
    loop {
        let c = sl(&t, j, j + 1);
        if c.is_empty() {
            // end of buffer; incomplete
            return Ok(Value::int(-1));
        }
        if c == ">" {
            return Ok(Value::int(j + 1));
        }
        if c == "'" || c == "\"" {
            match scan::declstringlit(&t, match_pos(j, t.len())) {
                Some(end) => j = end as i64,
                None => return Ok(Value::int(-1)),
            }
        } else {
            let (_, k, k_v) = self_scan_name(interp, this, j, declstartpos)?;
            if k < 0 {
                return Ok(k_v);
            }
            j = k;
        }
    }
}

/// `_parse_doctype_entity(self, i, declstartpos)`.
pub(crate) fn parse_doctype_entity(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    declstartpos: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let i = position(interp, i_v)?;
    let mut j;
    if sl(&t, i, i + 1) == "%" {
        j = i + 1;
        loop {
            let c = sl(&t, j, j + 1);
            if c.is_empty() {
                return Ok(Value::int(-1));
            }
            if is_space_str(c) {
                j += 1;
            } else {
                break;
            }
        }
    } else {
        j = i;
    }
    let (_, k, k_v) = self_scan_name(interp, this, j, declstartpos)?;
    if k < 0 {
        return Ok(k_v);
    }
    j = k;
    loop {
        // `c = self.rawdata[j:j+1]`: the attribute, re-read every time.
        let current = attr(interp, this, "rawdata")?;
        let c = if current.is_identical_to(&raw) {
            sl(&t, j, j + 1).to_string()
        } else {
            let other = text_source(&current)?;
            sl(&Text::of(&current, &other), j, j + 1).to_string()
        };
        if c.is_empty() {
            return Ok(Value::int(-1));
        }
        if c == "'" || c == "\"" {
            match scan::declstringlit(&t, match_pos(j, t.len())) {
                Some(end) => j = end as i64,
                None => return Ok(Value::int(-1)), // incomplete
            }
        } else if c == ">" {
            return Ok(Value::int(j + 1));
        } else {
            let (_, k, k_v) = self_scan_name(interp, this, j, declstartpos)?;
            if k < 0 {
                return Ok(k_v);
            }
            j = k;
        }
    }
}

/// `_scan_name(self, i, declstartpos)`.
pub(crate) fn scan_name(
    interp: &mut Interpreter,
    this: &Value,
    i_v: &Value,
    declstartpos: &Value,
) -> Result<Value> {
    rawdata!(interp, this => raw, src, t);
    let n = t.n();
    if equals(interp, i_v, &Value::int(n))? {
        return Ok(Value::tuple(vec![Value::none(), Value::int(-1)]));
    }
    let i = regex_pos(interp, i_v)?;
    let start = match_pos(i, t.len());
    if let Some((name_end, end)) = scan::declname(&t, start) {
        if i + (end - start) as i64 == n {
            // end of buffer
            return Ok(Value::tuple(vec![Value::none(), Value::int(-1)]));
        }
        let name = t.slice(start, name_end).to_ascii_lowercase();
        return Ok(Value::tuple(vec![
            Value::string(name),
            Value::int(end as i64),
        ]));
    }
    call_self(
        interp,
        this,
        Id::Updatepos,
        &[declstartpos.clone(), i_v.clone()],
    )?;
    let d = position(interp, declstartpos)?;
    Err(assertion_error(format!(
        "expected name token at {}",
        repr_str(sl(&t, d, d.saturating_add(20)))
    )))
}
