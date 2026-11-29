//! `Interpolation`, `BasicInterpolation`, `ExtendedInterpolation` and
//! `LegacyInterpolation`, plus the `self._interpolation.before_*(...)` calls
//! the parser makes.
//!
//! The `defaults` / `map` argument the source passes around is a
//! `ChainMap(vars, section, defaults)` built by `_unify_values`.  The native
//! path keeps it as the three dictionaries ([`Map::Chain`]) and only builds
//! the real `ChainMap` when Python code is about to see it.

use std::cell::RefCell;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::dispatch::{Id, Resolved, resolve};
use super::parser;
use super::scan::KeyPattern;
use super::support::{
    Generation, Text, add, append, attr, call, call_kw, call_method, chain, error_matches,
    exception_value, frame, generation_for, getitem, greater, is_stock, join, percent,
    raise_global, repr_of, str_in, truthy, try_except, try_getitem, type_error,
};

// --- the lookup map ------------------------------------------------------------

/// The mapping interpolation reads option values from.
pub(super) enum Map {
    /// `_ChainMap(vardict, sectiondict, self._defaults)`, built on demand.
    Chain {
        maps: [Value; 3],
        built: RefCell<Option<Value>>,
    },
    /// Any other mapping object (a `dict` from `items()`, a user
    /// `_unify_values` result, a `defaults` argument from Python).
    Object(Value),
}

impl Map {
    pub(super) fn chain(vardict: Value, sectiondict: Value, defaults: Value) -> Map {
        Map::Chain {
            maps: [vardict, sectiondict, defaults],
            built: RefCell::new(None),
        }
    }

    /// The Python object (the `ChainMap`, built once).
    pub(super) fn to_value(
        &self,
        interp: &mut Interpreter,
        generation: &Generation,
    ) -> Result<Value> {
        match self {
            Map::Object(value) => Ok(value.clone()),
            Map::Chain { maps, built } => {
                if let Some(value) = built.borrow().as_ref() {
                    return Ok(value.clone());
                }
                let value = call(interp, generation.chain_map.clone(), maps)?;
                *built.borrow_mut() = Some(value.clone());
                Ok(value)
            }
        }
    }

    /// `try: map[key] except KeyError:`.
    pub(super) fn try_get(
        &self,
        interp: &mut Interpreter,
        key: &Value,
    ) -> Result<std::result::Result<Value, PyError>> {
        match self {
            Map::Object(value) => try_getitem(interp, value, key),
            Map::Chain { maps, built } => {
                if let Some(value) = built.borrow().clone() {
                    return try_getitem(interp, &value, key);
                }
                // ChainMap.__getitem__: the first mapping holding the key,
                // else `__missing__` raises `KeyError(key)`.
                for mapping in maps {
                    if let Ok(found) = try_getitem(interp, mapping, key)? {
                        return Ok(Ok(found));
                    }
                }
                Ok(Err(PyError::key_error(key.clone())))
            }
        }
    }
}

// --- the parser's calls ------------------------------------------------------------

/// `self._interpolation.before_get(self, section, option, value, d)`.
pub(super) fn before_get(
    interp: &mut Interpreter,
    parser: &Value,
    section: &Value,
    option: &Value,
    value: Value,
    map: &Map,
) -> Result<Value> {
    let interpolation = attr(interp, parser, "_interpolation")?;
    before_get_on(interp, &interpolation, parser, section, option, value, map)
}

/// `interpolation.before_get(parser, section, option, value, map)`.
pub(super) fn before_get_on(
    interp: &mut Interpreter,
    interpolation: &Value,
    parser: &Value,
    section: &Value,
    option: &Value,
    value: Value,
    map: &Map,
) -> Result<Value> {
    match resolve(interp, interpolation, "before_get")? {
        Resolved::Native(Id::IBeforeGet) => Ok(value),
        Resolved::Native(Id::BiBeforeGet) => keyed_before_get(
            interp,
            interpolation,
            parser,
            section,
            option,
            value,
            map,
            KeyPattern::Basic,
        ),
        Resolved::Native(Id::EiBeforeGet) => keyed_before_get(
            interp,
            interpolation,
            parser,
            section,
            option,
            value,
            map,
            KeyPattern::Extended,
        ),
        Resolved::Native(Id::LiBeforeGet) => {
            let generation = generation_for(interpolation)?;
            let vars = map.to_value(interp, &generation)?;
            legacy_before_get(interp, interpolation, parser, section, option, value, &vars)
        }
        other => {
            let callee = callable(interp, interpolation, "before_get", other)?;
            let generation = generation_for(parser)?;
            let map = map.to_value(interp, &generation)?;
            call(
                interp,
                callee,
                &[parser.clone(), section.clone(), option.clone(), value, map],
            )
        }
    }
}

/// `self._interpolation.before_set(self, section, option, value)`.
pub(super) fn before_set(
    interp: &mut Interpreter,
    parser: &Value,
    section: &Value,
    option: &Value,
    value: Value,
) -> Result<Value> {
    let interpolation = attr(interp, parser, "_interpolation")?;
    match resolve(interp, &interpolation, "before_set")? {
        Resolved::Native(Id::IBeforeSet | Id::LiBeforeSet) => Ok(value),
        Resolved::Native(Id::BiBeforeSet) => {
            keyed_before_set(interp, &interpolation, value, KeyPattern::Basic)
        }
        Resolved::Native(Id::EiBeforeSet) => {
            keyed_before_set(interp, &interpolation, value, KeyPattern::Extended)
        }
        other => {
            let callee = callable(interp, &interpolation, "before_set", other)?;
            call(
                interp,
                callee,
                &[parser.clone(), section.clone(), option.clone(), value],
            )
        }
    }
}

/// `interpolation.before_read(parser, section, option, value)`, or `None`
/// when that is the native no-op (the caller may then skip the call).
pub(super) fn before_read_callee(
    interp: &mut Interpreter,
    interpolation: &Value,
) -> Result<Option<Value>> {
    match resolve(interp, interpolation, "before_read")? {
        Resolved::Native(Id::IBeforeRead) => Ok(None),
        other => Ok(Some(callable(interp, interpolation, "before_read", other)?)),
    }
}

/// `self._interpolation.before_write(self, section, option, value)`.
pub(super) fn before_write(
    interp: &mut Interpreter,
    parser: &Value,
    section: &Value,
    option: &Value,
    value: Value,
) -> Result<Value> {
    let interpolation = attr(interp, parser, "_interpolation")?;
    match resolve(interp, &interpolation, "before_write")? {
        Resolved::Native(Id::IBeforeWrite) => Ok(value),
        other => {
            let callee = callable(interp, &interpolation, "before_write", other)?;
            call(
                interp,
                callee,
                &[parser.clone(), section.clone(), option.clone(), value],
            )
        }
    }
}

/// The bound attribute behind a [`Resolved`] lookup.
pub(super) fn callable(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    resolved: Resolved,
) -> Result<Value> {
    match resolved {
        Resolved::Python(value) => Ok(value),
        Resolved::Native(_) => interp.get_attr(this, name),
    }
}

// --- BasicInterpolation / ExtendedInterpolation -----------------------------------

impl KeyPattern {
    fn sigil(self) -> &'static str {
        match self {
            KeyPattern::Basic => "%",
            KeyPattern::Extended => "$",
        }
    }

    fn open(self) -> u32 {
        match self {
            KeyPattern::Basic => u32::from(b'('),
            KeyPattern::Extended => u32::from(b'{'),
        }
    }

    fn stock(self) -> fn(&Generation) -> &Value {
        match self {
            KeyPattern::Basic => |g| &g.basic_keycre,
            KeyPattern::Extended => |g| &g.extended_keycre,
        }
    }

    /// The `InterpolationSyntaxError` text for a sigil followed by neither
    /// itself nor the opening bracket.
    fn bad_follow(self) -> &'static str {
        match self {
            KeyPattern::Basic => "'%%' must be followed by '%%' or '(', found: %r",
            KeyPattern::Extended => "'$' must be followed by '$' or '{', found: %r",
        }
    }
}

/// `before_get`: `L = []; self._interpolate_some(parser, option, L, value,
/// section, defaults, 1); return ''.join(L)`.
#[allow(clippy::too_many_arguments)]
fn keyed_before_get(
    interp: &mut Interpreter,
    this: &Value,
    parser: &Value,
    section: &Value,
    option: &Value,
    value: Value,
    map: &Map,
    pattern: KeyPattern,
) -> Result<Value> {
    let _frame = frame(interp)?;
    let accum = Value::list(Vec::new());
    interpolate_some(
        interp,
        this,
        parser,
        option,
        &accum,
        value,
        section,
        map,
        Value::int(1),
        pattern,
    )?;
    join(interp, "", &accum)
}

/// `self._interpolate_some(parser, option, accum, rest, section, map, depth)`.
#[allow(clippy::too_many_arguments)]
fn interpolate_some(
    interp: &mut Interpreter,
    this: &Value,
    parser: &Value,
    option: &Value,
    accum: &Value,
    rest: Value,
    section: &Value,
    map: &Map,
    depth: Value,
    pattern: KeyPattern,
) -> Result<()> {
    let _ = pattern;
    match resolve(interp, this, "_interpolate_some")? {
        Resolved::Native(Id::BiInterpolateSome) => interpolate_some_impl(
            interp,
            this,
            parser,
            option,
            accum,
            rest,
            section,
            map,
            depth,
            KeyPattern::Basic,
        ),
        Resolved::Native(Id::EiInterpolateSome) => interpolate_some_impl(
            interp,
            this,
            parser,
            option,
            accum,
            rest,
            section,
            map,
            depth,
            KeyPattern::Extended,
        ),
        other => {
            let callee = callable(interp, this, "_interpolate_some", other)?;
            let generation = generation_for(parser)?;
            let map = map.to_value(interp, &generation)?;
            call(
                interp,
                callee,
                &[
                    parser.clone(),
                    option.clone(),
                    accum.clone(),
                    rest,
                    section.clone(),
                    map,
                    depth,
                ],
            )?;
            Ok(())
        }
    }
}

/// `parser.get(section, option, raw=True[, fallback=...])`.
fn parser_get_raw(
    interp: &mut Interpreter,
    parser: &Value,
    section: &Value,
    option: &Value,
    fallback: Option<Value>,
) -> Result<Value> {
    match resolve(interp, parser, "get")? {
        Resolved::Native(Id::Get) => {
            let generation = generation_for(parser)?;
            let fallback = fallback.unwrap_or_else(|| generation.unset.clone());
            parser::get_impl(
                interp,
                parser,
                section.clone(),
                option.clone(),
                Value::bool_(true),
                Value::none(),
                fallback,
            )
        }
        other => {
            let callee = callable(interp, parser, "get", other)?;
            let mut kw = vec![("raw", Value::bool_(true))];
            if let Some(fallback) = fallback {
                kw.push(("fallback", fallback));
            }
            call_kw(interp, callee, &[section.clone(), option.clone()], &kw)
        }
    }
}

/// Where the `_KEYCRE` match of the current `rest` found the key: the
/// `group(1)` text and the code-point length `m.end()` of the match.
struct KeyMatch {
    name: Value,
    end: usize,
}

/// `m = self._KEYCRE.match(rest)` for `rest = text[pos:]`, natively when
/// `self._KEYCRE` is the module's own pattern.
fn key_match(
    interp: &mut Interpreter,
    this: &Value,
    text: &Text,
    pos: usize,
    pattern: KeyPattern,
) -> Result<Option<KeyMatch>> {
    let keycre = attr(interp, this, "_KEYCRE")?;
    if is_stock(&keycre, pattern.stock()) {
        return Ok(pattern
            .match_at(&text.cps[pos..])
            .map(|((a, b), end)| KeyMatch {
                name: text.slice(pos + a, pos + b),
                end,
            }));
    }
    let rest = text.slice(pos, text.len());
    let m = call_method(interp, &keycre, "match", &[rest])?;
    if m.is_none() {
        return Ok(None);
    }
    let name = call_method(interp, &m, "group", &[Value::int(1)])?;
    let end = call_method(interp, &m, "end", &[])?;
    let end = slice_index(interp, &end)?;
    let len = (text.len() - pos) as i64;
    let end = if end < 0 {
        (end + len).max(0)
    } else {
        end.min(len)
    };
    Ok(Some(KeyMatch {
        name,
        end: end as usize,
    }))
}

/// A slice bound from Python (`rest[m.end():]`).
fn slice_index(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    match value.kind() {
        ValueKind::Int(n) => return Ok(n),
        ValueKind::Bool(b) => return Ok(i64::from(b)),
        ValueKind::None => return Ok(0),
        _ => {}
    }
    let index = interp.value_to_index(value, |_| {
        type_error("slice indices must be integers or None or have an __index__ method")
    })?;
    match index.kind() {
        ValueKind::Int(n) => Ok(n),
        _ => Ok(i64::MAX),
    }
}

/// `_interpolate_some(self, parser, option, accum, rest, section, map,
/// depth)` of `BasicInterpolation` / `ExtendedInterpolation`.
#[allow(clippy::too_many_arguments)]
fn interpolate_some_impl(
    interp: &mut Interpreter,
    this: &Value,
    parser: &Value,
    option: &Value,
    accum: &Value,
    rest: Value,
    section: &Value,
    map: &Map,
    depth: Value,
    pattern: KeyPattern,
) -> Result<()> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let rawval = parser_get_raw(interp, parser, section, option, Some(rest.clone()))?;
    let max_depth = generation.global("MAX_INTERPOLATION_DEPTH")?;
    if greater(interp, &depth, &max_depth)? {
        return Err(raise_global(
            interp,
            &generation,
            "InterpolationDepthError",
            &[option.clone(), section.clone(), rawval],
        ));
    }
    let Some(text) = Text::new(&rest) else {
        return interpolate_some_generic(
            interp,
            this,
            parser,
            option,
            accum,
            rest,
            section,
            map,
            depth,
            pattern,
            &generation,
            &rawval,
        );
    };
    let sigil = u32::from(pattern.sigil().as_bytes()[0]);
    let n = text.len();
    let mut pos = 0;
    while pos < n {
        let Some(p) = text.cps[pos..].iter().position(|&c| c == sigil) else {
            append(interp, accum, text.slice(pos, n))?;
            return Ok(());
        };
        if p > 0 {
            append(interp, accum, text.slice(pos, pos + p))?;
            pos += p;
        }
        let c = text.cps.get(pos + 1).copied();
        if c == Some(sigil) {
            append(interp, accum, Value::string(pattern.sigil()))?;
            pos += 2;
        } else if c == Some(pattern.open()) {
            let Some(m) = key_match(interp, this, &text, pos, pattern)? else {
                let rest = text.slice(pos, n);
                return Err(syntax_error(
                    interp,
                    &generation,
                    option,
                    section,
                    "bad interpolation variable reference %r",
                    rest,
                    false,
                ));
            };
            pos += m.end;
            let rest_now = || text.slice(pos, n);
            resolve_key(
                interp,
                this,
                parser,
                option,
                accum,
                section,
                map,
                &depth,
                pattern,
                &generation,
                &rawval,
                m.name,
                rest_now,
            )?;
        } else {
            let rest = text.slice(pos, n);
            return Err(syntax_error(
                interp,
                &generation,
                option,
                section,
                pattern.bad_follow(),
                rest,
                true,
            ));
        }
    }
    Ok(())
}

/// `raise InterpolationSyntaxError(option, section, <fmt> % rest)` (`fmt %
/// (rest,)` when `tuple_arg`).
fn syntax_error(
    interp: &mut Interpreter,
    generation: &Generation,
    option: &Value,
    section: &Value,
    fmt: &str,
    rest: Value,
    tuple_arg: bool,
) -> PyError {
    let msg = if let Some(s) = rest.as_str() {
        let shown = Value::string(s).repr_raw();
        let fmt = fmt.replace("%%", "%");
        Ok(Value::string(fmt.replacen("%r", &shown, 1)))
    } else if tuple_arg {
        percent(interp, fmt, Value::tuple(vec![rest]))
    } else {
        percent(interp, fmt, rest)
    };
    match msg {
        Ok(msg) => raise_global(
            interp,
            generation,
            "InterpolationSyntaxError",
            &[option.clone(), section.clone(), msg],
        ),
        Err(err) => err,
    }
}

/// The handling of one `%(name)s` / `${name}` / `${section:name}` reference
/// whose `group(1)` is `name` (`rest` already advanced past it).
#[allow(clippy::too_many_arguments)]
fn resolve_key(
    interp: &mut Interpreter,
    this: &Value,
    parser: &Value,
    option: &Value,
    accum: &Value,
    section: &Value,
    map: &Map,
    depth: &Value,
    pattern: KeyPattern,
    generation: &Generation,
    rawval: &Value,
    name: Value,
    rest_now: impl Fn() -> Value,
) -> Result<()> {
    match pattern {
        KeyPattern::Basic => {
            // var = parser.optionxform(m.group(1))
            let var = parser::optionxform(interp, parser, name)?;
            let v = match map.try_get(interp, &var)? {
                Ok(v) => v,
                Err(key_error) => {
                    let exc = raise_global(
                        interp,
                        generation,
                        "InterpolationMissingOptionError",
                        &[option.clone(), section.clone(), rawval.clone(), var],
                    );
                    return Err(chain(interp, exc, key_error, true));
                }
            };
            if str_in(interp, "%", &v)? {
                let depth = add(interp, depth, &Value::int(1))?;
                interpolate_some(
                    interp, this, parser, option, accum, v, section, map, depth, pattern,
                )
            } else {
                append(interp, accum, v)
            }
        }
        KeyPattern::Extended => {
            // path = m.group(1).split(':')
            let path = call_method(interp, &name, "split", &[Value::string(":")])?;
            let parts = super::support::collect(interp, &path)?;
            let mut sect = section.clone();
            let mut opt = option.clone();
            let looked_up = try_except(
                interp,
                |interp| -> Result<Value> {
                    match parts.len() {
                        1 => {
                            opt = parser::optionxform(interp, parser, parts[0].clone())?;
                            match map.try_get(interp, &opt)? {
                                Ok(v) => Ok(v),
                                Err(err) => Err(err),
                            }
                        }
                        2 => {
                            sect = parts[0].clone();
                            opt = parser::optionxform(interp, parser, parts[1].clone())?;
                            parser_get_raw(interp, parser, &sect, &opt, None)
                        }
                        _ => {
                            let rest = rest_now();
                            Err(syntax_error(
                                interp,
                                generation,
                                option,
                                section,
                                "More than one ':' found: %r",
                                rest,
                                true,
                            ))
                        }
                    }
                },
                |interp, err| missing_key_error(interp, generation, err),
            )?;
            let v = match looked_up {
                Ok(v) => v,
                Err(err) => {
                    let joined = call_method(interp, &Value::string(":"), "join", &[path])?;
                    let exc = raise_global(
                        interp,
                        generation,
                        "InterpolationMissingOptionError",
                        &[option.clone(), section.clone(), rawval.clone(), joined],
                    );
                    return Err(chain(interp, exc, err, true));
                }
            };
            if str_in(interp, "$", &v)? {
                // dict(parser.items(sect, raw=True))
                let items = parser_items_raw(interp, parser, &sect)?;
                let dict = super::support::call_builtin(interp, "dict", &[items])?;
                let depth = add(interp, depth, &Value::int(1))?;
                interpolate_some(
                    interp,
                    this,
                    parser,
                    &opt,
                    accum,
                    v,
                    &sect,
                    &Map::Object(dict),
                    depth,
                    pattern,
                )
            } else {
                append(interp, accum, v)
            }
        }
    }
}

/// `except (KeyError, NoSectionError, NoOptionError):`.
fn missing_key_error(interp: &mut Interpreter, generation: &Generation, err: &PyError) -> bool {
    if err.class_name_is("KeyError") {
        return true;
    }
    ["NoSectionError", "NoOptionError"].iter().any(|name| {
        generation
            .global(name)
            .is_ok_and(|class| error_matches(interp, err, &class))
    })
}

/// `parser.items(sect, raw=True)`.
fn parser_items_raw(interp: &mut Interpreter, parser: &Value, sect: &Value) -> Result<Value> {
    match resolve(interp, parser, "items")? {
        Resolved::Native(Id::Items) => parser::items_impl(
            interp,
            parser,
            sect.clone(),
            Value::bool_(true),
            Value::none(),
        ),
        other => {
            let callee = callable(interp, parser, "items", other)?;
            call_kw(
                interp,
                callee,
                std::slice::from_ref(sect),
                &[("raw", Value::bool_(true))],
            )
        }
    }
}

/// The `_interpolate_some` loop for a `rest` that is not an exact `str`,
/// through the generic object protocols.
#[allow(clippy::too_many_arguments)]
fn interpolate_some_generic(
    interp: &mut Interpreter,
    this: &Value,
    parser: &Value,
    option: &Value,
    accum: &Value,
    mut rest: Value,
    section: &Value,
    map: &Map,
    depth: Value,
    pattern: KeyPattern,
    generation: &Generation,
    rawval: &Value,
) -> Result<()> {
    use crate::builtin_modules::operator::getitem_value;
    use crate::interpreter::make_slice_value;
    let sigil = Value::string(pattern.sigil());
    let open = match pattern {
        KeyPattern::Basic => "(",
        KeyPattern::Extended => "{",
    };
    let slice = |interp: &mut Interpreter, v: &Value, lo: Option<Value>, hi: Option<Value>| {
        getitem_value(interp, v.clone(), make_slice_value(lo, hi, None))
    };
    while truthy(interp, &rest)? {
        let p = call_method(interp, &rest, "find", std::slice::from_ref(&sigil))?;
        if greater(interp, &Value::int(0), &p)? {
            append(interp, accum, rest)?;
            return Ok(());
        }
        if greater(interp, &p, &Value::int(0))? {
            let head = slice(interp, &rest, None, Some(p.clone()))?;
            append(interp, accum, head)?;
            rest = slice(interp, &rest, Some(p), None)?;
        }
        let c = slice(interp, &rest, Some(Value::int(1)), Some(Value::int(2)))?;
        if super::support::equals(interp, &c, &sigil)? {
            append(interp, accum, sigil.clone())?;
            rest = slice(interp, &rest, Some(Value::int(2)), None)?;
        } else if super::support::equals(interp, &c, &Value::string(open))? {
            let keycre = attr(interp, this, "_KEYCRE")?;
            let m = call_method(interp, &keycre, "match", std::slice::from_ref(&rest))?;
            if m.is_none() {
                return Err(syntax_error(
                    interp,
                    generation,
                    option,
                    section,
                    "bad interpolation variable reference %r",
                    rest,
                    false,
                ));
            }
            let name = call_method(interp, &m, "group", &[Value::int(1)])?;
            let end = call_method(interp, &m, "end", &[])?;
            rest = slice(interp, &rest, Some(end), None)?;
            let rest_now = rest.clone();
            resolve_key(
                interp,
                this,
                parser,
                option,
                accum,
                section,
                map,
                &depth,
                pattern,
                generation,
                rawval,
                name,
                || rest_now.clone(),
            )?;
        } else {
            return Err(syntax_error(
                interp,
                generation,
                option,
                section,
                pattern.bad_follow(),
                rest,
                true,
            ));
        }
    }
    Ok(())
}

/// `before_set` of `BasicInterpolation` / `ExtendedInterpolation`.
fn keyed_before_set(
    interp: &mut Interpreter,
    this: &Value,
    value: Value,
    pattern: KeyPattern,
) -> Result<Value> {
    let _frame = frame(interp)?;
    let sigil = pattern.sigil();
    let doubled = format!("{sigil}{sigil}");
    // tmp_value = value.replace('%%', '')
    let tmp = match value.as_str() {
        Some(s) => Value::string(s.replace(&doubled, "")),
        None => call_method(
            interp,
            &value,
            "replace",
            &[Value::string(&doubled), Value::string("")],
        )?,
    };
    // tmp_value = self._KEYCRE.sub('', tmp_value)
    let keycre = attr(interp, this, "_KEYCRE")?;
    let tmp_text = if is_stock(&keycre, pattern.stock()) {
        Text::new(&tmp).map(|text| pattern.sub_empty(&text.cps))
    } else {
        None
    };
    let position = match tmp_text {
        Some(cps) => {
            let sigil_cp = u32::from(sigil.as_bytes()[0]);
            cps.iter().position(|&c| c == sigil_cp)
        }
        None => {
            let tmp = call_method(interp, &keycre, "sub", &[Value::string(""), tmp])?;
            if !str_in(interp, sigil, &tmp)? {
                return Ok(value);
            }
            let found = call_method(interp, &tmp, "find", &[Value::string(sigil)])?;
            let msg = percent(
                interp,
                "invalid interpolation syntax in %r at position %d",
                Value::tuple(vec![value, found]),
            )?;
            return Err(super::support::value_error(
                super::support::str_text(&msg).unwrap_or_default(),
            ));
        }
    };
    match position {
        None => Ok(value),
        Some(at) => {
            let shown = repr_of(interp, &value)?;
            Err(super::support::value_error(format!(
                "invalid interpolation syntax in {shown} at position {at}"
            )))
        }
    }
}

// --- LegacyInterpolation -----------------------------------------------------------

/// `LegacyInterpolation.before_get(self, parser, section, option, value,
/// vars)`.
fn legacy_before_get(
    interp: &mut Interpreter,
    this: &Value,
    parser: &Value,
    section: &Value,
    option: &Value,
    value: Value,
    vars: &Value,
) -> Result<Value> {
    use crate::ast::BinaryOp;
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let rawval = value.clone();
    let mut value = value;
    let mut depth = generation.global("MAX_INTERPOLATION_DEPTH")?;
    let has_reference = |interp: &mut Interpreter, value: &Value| -> Result<bool> {
        Ok(truthy(interp, value)? && str_in(interp, "%(", value)?)
    };
    while truthy(interp, &depth)? {
        depth = interp.eval_binary(depth, BinaryOp::Sub, Value::int(1))?;
        if !has_reference(interp, &value)? {
            break;
        }
        // replace = functools.partial(self._interpolation_replace, parser=parser)
        let functools = generation.global("functools")?;
        let partial = interp.get_attr(&functools, "partial")?;
        let method = interp.get_attr(this, "_interpolation_replace")?;
        let replace = call_kw(interp, partial, &[method], &[("parser", parser.clone())])?;
        let keycre = attr(interp, this, "_KEYCRE")?;
        value = call_method(interp, &keycre, "sub", &[replace, value])?;
        let formatted = try_except(
            interp,
            |interp| interp.eval_binary(value.clone(), BinaryOp::Mod, vars.clone()),
            |_, err| err.class_name_is("KeyError"),
        )?;
        value = match formatted {
            Ok(v) => v,
            Err(err) => {
                let exc = exception_value(interp, err.clone())?;
                let exc_args = interp.get_attr(&exc, "args")?;
                let key = getitem(interp, &exc_args, &Value::int(0))?;
                let new = raise_global(
                    interp,
                    &generation,
                    "InterpolationMissingOptionError",
                    &[option.clone(), section.clone(), rawval, key],
                );
                return Err(chain(interp, new, PyError::raised(exc), true));
            }
        };
    }
    if has_reference(interp, &value)? {
        return Err(raise_global(
            interp,
            &generation,
            "InterpolationDepthError",
            &[option.clone(), section.clone(), rawval],
        ));
    }
    Ok(value)
}

// --- Python entry points --------------------------------------------------------------

fn entry_get(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
    sig: &args::Sig,
    id: Id,
) -> Result<Value> {
    let mut b = bind(sig, call_args)?;
    let this = b.or_none(0);
    let parser = b.or_none(1);
    let section = b.or_none(2);
    let option = b.or_none(3);
    let value = b.or_none(4);
    let defaults = b.or_none(5);
    let map = Map::Object(defaults);
    match id {
        Id::IBeforeGet => {
            let _frame = frame(interp)?;
            Ok(value)
        }
        Id::BiBeforeGet => keyed_before_get(
            interp,
            &this,
            &parser,
            &section,
            &option,
            value,
            &map,
            KeyPattern::Basic,
        ),
        Id::EiBeforeGet => keyed_before_get(
            interp,
            &this,
            &parser,
            &section,
            &option,
            value,
            &map,
            KeyPattern::Extended,
        ),
        _ => {
            let Map::Object(vars) = map else {
                unreachable!("entry maps are objects")
            };
            legacy_before_get(interp, &this, &parser, &section, &option, value, &vars)
        }
    }
}

/// `Interpolation.before_get(self, parser, section, option, value, defaults)`.
pub(super) fn i_before_get(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    entry_get(interp, a, &args::I_BEFORE_GET, Id::IBeforeGet)
}

/// `BasicInterpolation.before_get(...)`.
pub(super) fn bi_before_get(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    entry_get(interp, a, &args::BI_BEFORE_GET, Id::BiBeforeGet)
}

/// `ExtendedInterpolation.before_get(...)`.
pub(super) fn ei_before_get(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    entry_get(interp, a, &args::EI_BEFORE_GET, Id::EiBeforeGet)
}

/// `LegacyInterpolation.before_get(self, parser, section, option, value, vars)`.
pub(super) fn li_before_get(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    entry_get(interp, a, &args::LI_BEFORE_GET, Id::LiBeforeGet)
}

/// `before_set` / `before_read` / `before_write` returning `value` as is.
pub(super) fn passthrough(
    interp: &mut Interpreter,
    a: &[ExpandedCallArg],
    sig: &args::Sig,
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(sig, a)?;
    Ok(b.or_none(4))
}

fn entry_set(
    interp: &mut Interpreter,
    a: &[ExpandedCallArg],
    sig: &args::Sig,
    pattern: KeyPattern,
) -> Result<Value> {
    let mut b = bind(sig, a)?;
    let this = b.or_none(0);
    let value = b.or_none(4);
    keyed_before_set(interp, &this, value, pattern)
}

/// `BasicInterpolation.before_set(self, parser, section, option, value)`.
pub(super) fn bi_before_set(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    entry_set(interp, a, &args::BI_BEFORE_SET, KeyPattern::Basic)
}

/// `ExtendedInterpolation.before_set(self, parser, section, option, value)`.
pub(super) fn ei_before_set(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    entry_set(interp, a, &args::EI_BEFORE_SET, KeyPattern::Extended)
}

fn entry_interpolate_some(
    interp: &mut Interpreter,
    a: &[ExpandedCallArg],
    sig: &args::Sig,
    pattern: KeyPattern,
) -> Result<Value> {
    let mut b = bind(sig, a)?;
    let this = b.or_none(0);
    let parser = b.or_none(1);
    let option = b.or_none(2);
    let accum = b.or_none(3);
    let rest = b.or_none(4);
    let section = b.or_none(5);
    let map = Map::Object(b.or_none(6));
    let depth = b.or_none(7);
    interpolate_some_impl(
        interp, &this, &parser, &option, &accum, rest, &section, &map, depth, pattern,
    )?;
    Ok(Value::none())
}

/// `BasicInterpolation._interpolate_some(...)`.
pub(super) fn bi_interpolate_some(
    interp: &mut Interpreter,
    a: &[ExpandedCallArg],
) -> Result<Value> {
    entry_interpolate_some(interp, a, &args::BI_INTERPOLATE_SOME, KeyPattern::Basic)
}

/// `ExtendedInterpolation._interpolate_some(...)`.
pub(super) fn ei_interpolate_some(
    interp: &mut Interpreter,
    a: &[ExpandedCallArg],
) -> Result<Value> {
    entry_interpolate_some(interp, a, &args::EI_INTERPOLATE_SOME, KeyPattern::Extended)
}

/// `LegacyInterpolation.__init__(self, *args, **kwargs)`.
pub(super) fn li_init(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::LI_INIT, a)?;
    let this = b.or_none(0);
    let generation = generation_for(&this)?;
    // super().__init__(*args, **kwargs)
    let class = generation
        .class("LegacyInterpolation")
        .cloned()
        .ok_or_else(|| PyError::runtime("configparser: missing LegacyInterpolation".into()))?;
    let proxy =
        super::support::call_builtin(interp, "super", &[Value::py_class(class), this.clone()])?;
    let init = interp.get_attr(&proxy, "__init__")?;
    let mut call_args = super::support::positional(&b.var_pos);
    call_args.extend(b.var_kw.drain(..).map(|(name, value)| ExpandedCallArg {
        name: Some(name),
        value,
    }));
    interp.call_function_expanded(init, &call_args)?;
    // warnings.warn(..., DeprecationWarning, stacklevel=2)
    let warnings = generation.global("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let builtins = interp.load_module("builtins")?;
    let category = interp.get_attr(&builtins, "DeprecationWarning")?;
    call_kw(
        interp,
        warn,
        &[
            Value::string(
                "LegacyInterpolation has been deprecated since Python 3.2 and will be removed \
                 from the configparser module in Python 3.13. Use BasicInterpolation or \
                 ExtendedInterpolation instead.",
            ),
            category,
        ],
        &[("stacklevel", Value::int(1))],
    )?;
    Ok(Value::none())
}

/// `LegacyInterpolation._interpolation_replace(match, parser)`.
pub(super) fn li_replace(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::LI_REPLACE, a)?;
    let m = b.or_none(0);
    let parser = b.or_none(1);
    let s = call_method(interp, &m, "group", &[Value::int(1)])?;
    if s.is_none() {
        return call_method(interp, &m, "group", &[]);
    }
    let name = call_method(interp, &parser, "optionxform", &[s])?;
    percent(interp, "%%(%s)s", name)
}
