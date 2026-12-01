//! Replacement templates of `sub` / `subn` / `Match.expand`: the compiled
//! form of `_parser.parse_template` (`_sre.template`), `expand_template`, and
//! the piece list `pattern_subx` joins into the result.

use std::rc::Rc;

use super::api::{self, type_error};
use super::objects::{PatternData, Subject};
use super::parser::{self, TemplateError, TemplatePart};
use crate::builtin_modules::bz2::support::call;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike};
use crate::interpreter::{Interpreter, builtin_data_backing, value_type_name_str};
use crate::value::{Value, ValueKind};

/// `re._compile_template`'s cache key: the replacement's type and text.
pub(super) type TemplateKey = (bool, Vec<u8>);

/// How many compiled templates a pattern keeps.
const TEMPLATE_CACHE: usize = 16;

/// A literal run of a template, in the template's own type.
pub(super) enum Chunk {
    Text(String),
    Raw(Vec<u8>),
}

impl Chunk {
    fn is_empty(&self) -> bool {
        match self {
            Chunk::Text(text) => text.is_empty(),
            Chunk::Raw(raw) => raw.is_empty(),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Chunk::Text(text) => Value::string(text),
            Chunk::Raw(raw) => Value::bytes(raw.clone()),
        }
    }
}

/// `_sre.template(pattern, [literal, group, literal, ...])`.
pub(super) struct Template {
    pub(super) is_bytes: bool,
    head: Chunk,
    /// Each group reference and the literal that follows it.
    items: Vec<(usize, Chunk)>,
}

fn chunk(is_bytes: bool, literal: &[u32]) -> Chunk {
    if is_bytes {
        Chunk::Raw(literal.iter().map(|&c| c as u8).collect())
    } else {
        Chunk::Text(parser::cps_to_string(literal))
    }
}

/// The characters of a replacement: a `str`'s code points or the bytes of a
/// bytes-like object (`Tokenizer.__init__`).
fn repl_chars(interp: &mut Interpreter, repl: &Value) -> Result<(bool, Vec<u32>, Vec<u8>)> {
    let text = match repl.as_str() {
        Some(text) => Some(text.to_string()),
        None => builtin_data_backing(repl).and_then(|b| b.as_str().map(str::to_string)),
    };
    if let Some(text) = text {
        let cps = pyrust_core::cesu8_codepoints(&text).collect();
        return Ok((false, cps, text.into_bytes()));
    }
    match PyBytesLike::try_from_value_with_interp(interp, repl, "", "") {
        Ok(buffer) => {
            let raw = buffer.into_vec();
            Ok((true, raw.iter().map(|&b| u32::from(b)).collect(), raw))
        }
        Err(_) => Err(type_error(format!(
            "decoding to str: need a bytes-like object, {} found",
            value_type_name_str(repl)
        ))),
    }
}

/// `re._compile_template(pattern, repl)`.
pub(super) fn compile(
    interp: &mut Interpreter,
    pat: &PatternData,
    repl: &Value,
) -> Result<Rc<Template>> {
    let (is_bytes, cps, raw) = repl_chars(interp, repl)?;
    let key: TemplateKey = (is_bytes, raw);
    if let Some((_, cached)) = pat.templates.borrow().iter().find(|(k, _)| *k == key) {
        return Ok(Rc::clone(cached));
    }
    let mut host = api::InterpHost { interp };
    let parts =
        match parser::parse_template(&cps, !is_bytes, pat.groups, &pat.groupindex, &mut host) {
            Ok(parts) => parts,
            Err(TemplateError::Re { msg, pos }) => {
                return Err(api::re_error(interp, &msg, Some(repl), pos));
            }
            Err(TemplateError::Index(msg)) => return Err(PyError::named("IndexError", msg)),
        };
    let mut parts = parts.into_iter();
    let head = match parts.next() {
        Some(TemplatePart::Literal(literal)) => chunk(is_bytes, &literal),
        _ => chunk(is_bytes, &[]),
    };
    let mut items = Vec::new();
    while let Some(part) = parts.next() {
        let TemplatePart::Group(group) = part else {
            continue;
        };
        let literal = match parts.next() {
            Some(TemplatePart::Literal(literal)) => chunk(is_bytes, &literal),
            _ => chunk(is_bytes, &[]),
        };
        items.push((group, literal));
    }
    let compiled = Rc::new(Template {
        is_bytes,
        head,
        items,
    });
    let mut cache = pat.templates.borrow_mut();
    if cache.len() >= TEMPLATE_CACHE {
        cache.remove(0);
    }
    cache.push((key, Rc::clone(&compiled)));
    Ok(compiled)
}

/// What `pattern_subx` substitutes for each match.
pub(super) enum Filter {
    /// A replacement without group references, appended as is.
    Literal(Value),
    Template(Rc<Template>),
    Callable(Value),
}

/// Choose the filter for a `repl` argument.
pub(super) fn filter_for(
    interp: &mut Interpreter,
    _pattern: &Value,
    pat: &PatternData,
    repl: &Value,
) -> Result<Filter> {
    // A string without a backslash is a literal.
    let literal = match repl.kind() {
        ValueKind::Str(text) => Some(!text.as_bytes().contains(&b'\\')),
        ValueKind::Bytes(raw) => Some(!raw.contains(&b'\\')),
        _ => None,
    };
    match literal {
        Some(true) => return Ok(Filter::Literal(repl.clone())),
        Some(false) => {}
        None => {
            let callable = call(
                interp,
                Value::builtin_function("callable"),
                std::slice::from_ref(repl),
            )?;
            if interp.truthy_value(&callable)? {
                return Ok(Filter::Callable(repl.clone()));
            }
            // Another string-like object: literal unless it has a backslash.
            if let Ok((_, cps, _)) = repl_chars(interp, repl)
                && !cps.contains(&(b'\\' as u32))
            {
                return Ok(Filter::Literal(repl.clone()));
            }
        }
    }
    // Not a literal: hand it over to the template compiler.
    let compiled = compile(interp, pat, repl)?;
    if compiled.items.is_empty() {
        return Ok(Filter::Literal(compiled.head.to_value()));
    }
    Ok(Filter::Template(compiled))
}

/// The list of pieces `pattern_subx` joins: the result is built as the
/// pieces arrive, and a piece of the wrong type fails at the join, naming
/// its index.
pub(super) struct Joiner {
    is_bytes: bool,
    text: String,
    raw: Vec<u8>,
    pieces: usize,
    bad: Option<(usize, String)>,
}

impl Joiner {
    pub(super) fn new(is_bytes: bool, capacity: usize) -> Self {
        Joiner {
            is_bytes,
            text: String::with_capacity(if is_bytes { 0 } else { capacity }),
            raw: Vec::with_capacity(if is_bytes { capacity } else { 0 }),
            pieces: 0,
            bad: None,
        }
    }

    /// A slice of the subject, as one piece.
    pub(super) fn slice(&mut self, subj: &Subject, from: usize, to: usize) {
        self.push_slice(subj, from, to);
        self.pieces += 1;
    }

    fn push_slice(&mut self, subj: &Subject, from: usize, to: usize) {
        if self.is_bytes {
            self.raw.extend_from_slice(subj.text(from, to));
        } else {
            self.text.push_str(subj.str_slice(from, to));
        }
    }

    fn mismatch(&mut self, value: &Value) {
        if self.bad.is_none() {
            self.bad = Some((self.pieces, value_type_name_str(value).to_string()));
        }
    }

    /// An object returned by a replacement function or a literal filter, as
    /// one piece (`None` is dropped).
    pub(super) fn value(&mut self, interp: &mut Interpreter, value: &Value) -> Result<()> {
        if value.is_none() {
            return Ok(());
        }
        if self.is_bytes {
            match value.kind() {
                ValueKind::Bytes(raw) => self.raw.extend_from_slice(raw),
                ValueKind::Str(_) => self.mismatch(value),
                _ => match PyBytesLike::try_from_value_with_interp(interp, value, "", "") {
                    Ok(buffer) => self.raw.extend_from_slice(&buffer),
                    Err(_) => self.mismatch(value),
                },
            }
        } else {
            match value.as_str() {
                Some(text) => self.text.push_str(text),
                None => match builtin_data_backing(value).filter(Value::is_str) {
                    Some(backing) => self.text.push_str(backing.as_str().unwrap_or("")),
                    None => self.mismatch(value),
                },
            }
        }
        self.pieces += 1;
        Ok(())
    }

    /// The joined result.
    pub(super) fn finish(self) -> Result<Value> {
        if let Some((index, type_name)) = self.bad {
            return Err(type_error(if self.is_bytes {
                format!("sequence item {index}: expected a bytes-like object, {type_name} found")
            } else {
                format!("sequence item {index}: expected str instance, {type_name} found")
            }));
        }
        Ok(if self.is_bytes {
            Value::bytes(self.raw)
        } else {
            Value::string(self.text)
        })
    }
}

/// `expand_template`: append the expansion of `template` to `out` as one
/// piece.  `group` yields the unit span of a matched group.
pub(super) fn expand_into(
    interp: &mut Interpreter,
    template: &Template,
    subj: &Subject,
    out: &mut Joiner,
    group: impl Fn(usize) -> Option<(usize, usize)>,
) -> Result<()> {
    if template.is_bytes != subj.is_bytes {
        // The pieces are joined in the template's type: the first matched
        // group is of the subject's type and fails that join.
        let mut index = 1;
        for (number, literal) in &template.items {
            if group(*number).is_some() {
                return Err(type_error(if template.is_bytes {
                    format!("sequence item {index}: expected a bytes-like object, str found")
                } else {
                    format!("sequence item {index}: expected str instance, bytes found")
                }));
            }
            if !literal.is_empty() {
                index += 1;
            }
        }
        // No group matched: the expansion is the template's literals.
        let mut joined = Joiner::new(template.is_bytes, 0);
        joined.chunk(&template.head);
        for (_, literal) in &template.items {
            joined.chunk(literal);
        }
        let value = joined.finish()?;
        return out.value(interp, &value);
    }
    out.chunk(&template.head);
    for (number, literal) in &template.items {
        if let Some((from, to)) = group(*number) {
            out.push_slice(subj, from, to);
        }
        out.chunk(literal);
    }
    out.pieces += 1;
    Ok(())
}

impl Joiner {
    fn chunk(&mut self, chunk: &Chunk) {
        match chunk {
            Chunk::Text(text) => self.text.push_str(text),
            Chunk::Raw(raw) => self.raw.extend_from_slice(raw),
        }
    }
}
