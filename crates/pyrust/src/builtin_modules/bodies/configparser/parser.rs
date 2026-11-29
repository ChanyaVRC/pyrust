//! `RawConfigParser` and `ConfigParser`: every method but `_read` and
//! `_join_multiline_values` (`read.rs`), written as the CPython source reads,
//! with each `self.<method>(...)` going back through [`resolve`].

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::dispatch::{Id, Resolved, resolve, resolve_dunder, resolve_super};
use super::interpolation::{self, Map, callable};
use super::read;
use super::scan;
use super::support::{
    Generation, Items, PyIter, add, append, attr, call, call_builtin, call_kw, call_kw_extra,
    call_method, chain, collect, contains, delitem, dict_keys, equals, error_matches, format_of,
    frame, generation_for, getitem, is_str, isinstance, len_of, lower, new_dict, new_set,
    not_equals, percent, positional, raise_global, repr_of, set_add, set_attr, setitem, str_text,
    to_str, truthy, try_except, try_getitem, type_error, type_str, value_error,
};

// --- shared helpers -------------------------------------------------------------------

/// `self._dict()`.
pub(super) fn new_section_dict(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let generation = generation_for(this)?;
    let factory = attr(interp, this, "_dict")?;
    if factory.is_identical_to(&generation.dict_type) {
        return Ok(new_dict());
    }
    call(interp, factory, &[])
}

/// `not section or section == self.default_section`.
fn is_default_or_empty(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<bool> {
    if !truthy(interp, section)? {
        return Ok(true);
    }
    let default_section = attr(interp, this, "default_section")?;
    equals(interp, section, &default_section)
}

/// `except (<names>):` against the module globals.
fn matches_globals(
    interp: &mut Interpreter,
    generation: &Generation,
    err: &PyError,
    names: &[&str],
) -> bool {
    names.iter().any(|name| {
        generation
            .global(name)
            .is_ok_and(|class| error_matches(interp, err, &class))
    })
}

/// `raise NoSectionError(section) from None` while handling `key_error`.
fn no_section_from_none(
    interp: &mut Interpreter,
    generation: &Generation,
    section: &Value,
    key_error: PyError,
) -> PyError {
    let exc = raise_global(
        interp,
        generation,
        "NoSectionError",
        std::slice::from_ref(section),
    );
    chain(interp, exc, key_error, true)
}

/// `self._sections[section]`, raising `NoSectionError(section) from None`.
fn section_dict(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<Value> {
    let sections = attr(interp, this, "_sections")?;
    match try_getitem(interp, &sections, section)? {
        Ok(found) => Ok(found),
        Err(key_error) => {
            let generation = generation_for(this)?;
            Err(no_section_from_none(
                interp,
                &generation,
                section,
                key_error,
            ))
        }
    }
}

/// `SectionProxy(self, name)` (the module global).
fn new_proxy(interp: &mut Interpreter, this: &Value, name: &Value) -> Result<Value> {
    let generation = generation_for(this)?;
    let class = generation.global("SectionProxy")?;
    call(interp, class, &[this.clone(), name.clone()])
}

// --- self.<method>(...) ------------------------------------------------------------------

/// `self.optionxform(optionstr)`.
pub(super) fn optionxform(
    interp: &mut Interpreter,
    this: &Value,
    optionstr: Value,
) -> Result<Value> {
    match resolve(interp, this, "optionxform")? {
        Resolved::Native(Id::Optionxform) => lower(interp, &optionstr),
        other => {
            let callee = callable(interp, this, "optionxform", other)?;
            call(interp, callee, &[optionstr])
        }
    }
}

/// `self.has_section(section)`.
fn call_has_section(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<bool> {
    let result = match resolve(interp, this, "has_section")? {
        Resolved::Native(Id::HasSection) => return has_section_impl(interp, this, section),
        other => {
            let callee = callable(interp, this, "has_section", other)?;
            call(interp, callee, std::slice::from_ref(section))?
        }
    };
    truthy(interp, &result)
}

/// `self.has_option(section, option)`.
pub(super) fn call_has_option(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
) -> Result<Value> {
    match resolve(interp, this, "has_option")? {
        Resolved::Native(Id::HasOption) => Ok(Value::bool_(has_option_impl(
            interp, this, section, option,
        )?)),
        other => {
            let callee = callable(interp, this, "has_option", other)?;
            call(interp, callee, &[section.clone(), option.clone()])
        }
    }
}

/// `self.add_section(section)`.
fn call_add_section(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<()> {
    match resolve(interp, this, "add_section")? {
        Resolved::Native(Id::AddSection) => add_section_impl(interp, this, section),
        Resolved::Native(Id::CpAddSection) => cp_add_section_impl(interp, this, section),
        other => {
            let callee = callable(interp, this, "add_section", other)?;
            call(interp, callee, std::slice::from_ref(section))?;
            Ok(())
        }
    }
}

/// `self.set(section, option, value)`.
pub(super) fn call_set(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
    value: Value,
) -> Result<Value> {
    match resolve(interp, this, "set")? {
        Resolved::Native(Id::Set) => {
            set_impl(interp, this, section, option, value)?;
            Ok(Value::none())
        }
        Resolved::Native(Id::CpSet) => {
            cp_set_impl(interp, this, section, option, value)?;
            Ok(Value::none())
        }
        other => {
            let callee = callable(interp, this, "set", other)?;
            call(interp, callee, &[section.clone(), option.clone(), value])
        }
    }
}

/// `self.get(section, option, **kwargs)` with call-site keywords.
pub(super) fn call_get(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
    kwargs: Vec<(String, Value)>,
) -> Result<Value> {
    match resolve(interp, this, "get")? {
        Resolved::Native(Id::Get) => {
            let mut call_args = positional(&[this.clone(), section.clone(), option.clone()]);
            call_args.extend(kwargs.into_iter().map(|(name, value)| ExpandedCallArg {
                name: Some(name),
                value,
            }));
            get_entry(interp, &call_args)
        }
        other => {
            let callee = callable(interp, this, "get", other)?;
            call_kw_extra(
                interp,
                callee,
                &[section.clone(), option.clone()],
                &[],
                &kwargs,
            )
        }
    }
}

/// `self.options(section)`.
pub(super) fn call_options(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
) -> Result<Value> {
    match resolve(interp, this, "options")? {
        Resolved::Native(Id::Options) => options_impl(interp, this, section),
        other => {
            let callee = callable(interp, this, "options", other)?;
            call(interp, callee, std::slice::from_ref(section))
        }
    }
}

/// `self.defaults()`.
pub(super) fn call_defaults(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    match resolve(interp, this, "defaults")? {
        Resolved::Native(Id::Defaults) => attr(interp, this, "_defaults"),
        other => {
            let callee = callable(interp, this, "defaults", other)?;
            call(interp, callee, &[])
        }
    }
}

/// `self.remove_option(section, option)`.
pub(super) fn call_remove_option(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
) -> Result<Value> {
    match resolve(interp, this, "remove_option")? {
        Resolved::Native(Id::RemoveOption) => Ok(Value::bool_(remove_option_impl(
            interp, this, section, option,
        )?)),
        other => {
            let callee = callable(interp, this, "remove_option", other)?;
            call(interp, callee, &[section.clone(), option.clone()])
        }
    }
}

/// `self._validate_value_types(**kw)`.
pub(super) fn call_validate(
    interp: &mut Interpreter,
    this: &Value,
    kw: &[(&str, Value)],
) -> Result<()> {
    match resolve(interp, this, "_validate_value_types")? {
        Resolved::Native(Id::ValidateValueTypes) => {
            let pick = |name: &str| {
                kw.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| Value::string(""))
            };
            validate_impl(
                interp,
                this,
                &pick("section"),
                &pick("option"),
                &pick("value"),
            )
        }
        other => {
            let callee = callable(interp, this, "_validate_value_types", other)?;
            call_kw(interp, callee, &[], kw)?;
            Ok(())
        }
    }
}

/// `self.read_dict(dictionary[, source])`.
fn call_read_dict(interp: &mut Interpreter, this: &Value, dictionary: Value) -> Result<()> {
    match resolve(interp, this, "read_dict")? {
        Resolved::Native(Id::ReadDict) => {
            read_dict_impl(interp, this, &dictionary, &Value::string("<dict>"))
        }
        other => {
            let callee = callable(interp, this, "read_dict", other)?;
            call(interp, callee, &[dictionary])?;
            Ok(())
        }
    }
}

/// `self._read(fp, fpname)`.
pub(super) fn call_read(
    interp: &mut Interpreter,
    this: &Value,
    fp: &Value,
    fpname: &Value,
) -> Result<()> {
    match resolve(interp, this, "_read")? {
        Resolved::Native(Id::ReadPrivate) => {
            read::read_impl(interp, this, read::Lines::Python(fp.clone()), fpname)
        }
        other => {
            let callee = callable(interp, this, "_read", other)?;
            call(interp, callee, &[fp.clone(), fpname.clone()])?;
            Ok(())
        }
    }
}

/// `self._unify_values(section, vars)`.
fn call_unify(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    vars: &Value,
) -> Result<Map> {
    match resolve(interp, this, "_unify_values")? {
        Resolved::Native(Id::UnifyValues) => unify_impl(interp, this, section, vars),
        other => {
            let callee = callable(interp, this, "_unify_values", other)?;
            Ok(Map::Object(call(
                interp,
                callee,
                &[section.clone(), vars.clone()],
            )?))
        }
    }
}

/// `self._read_defaults(defaults)`.
fn call_read_defaults(interp: &mut Interpreter, this: &Value, defaults: &Value) -> Result<()> {
    match resolve(interp, this, "_read_defaults")? {
        Resolved::Native(Id::ReadDefaults) => read_defaults_impl(interp, this, defaults),
        Resolved::Native(Id::CpReadDefaults) => cp_read_defaults_impl(interp, this, defaults),
        other => {
            let callee = callable(interp, this, "_read_defaults", other)?;
            call(interp, callee, std::slice::from_ref(defaults))?;
            Ok(())
        }
    }
}

// --- __init__ -----------------------------------------------------------------------

/// `"|".join(re.escape(d) for d in delimiters)`, plus the delimiters as
/// code points when every one is an exact `str`.
fn escape_join(
    interp: &mut Interpreter,
    generation: &Generation,
    delimiters: &Value,
) -> Result<(Value, Option<Vec<Vec<u32>>>)> {
    let items = collect(interp, delimiters)?;
    if items.iter().all(Value::is_str) {
        let texts: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
        let joined = texts
            .iter()
            .map(|d| scan::re_escape(d))
            .collect::<Vec<_>>()
            .join("|");
        let mut cps: Vec<Vec<u32>> = texts
            .iter()
            .map(|d| super::support::codepoints(d))
            .collect();
        if cps.is_empty() {
            cps.push(Vec::new());
        }
        return Ok((Value::string(joined), Some(cps)));
    }
    let re = generation.global("re")?;
    let escape = interp.get_attr(&re, "escape")?;
    let mut escaped = Vec::with_capacity(items.len());
    for item in items {
        escaped.push(call(interp, escape.clone(), &[item])?);
    }
    let joined = call_method(interp, &Value::string("|"), "join", &[Value::list(escaped)])?;
    Ok((joined, None))
}

/// The custom `_optcre` patterns this module compiled, with their
/// delimiters, so `_read` can still match them natively.
struct CustomPattern {
    pattern: Value,
    delimiters: Vec<Vec<u32>>,
    nv: bool,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: `_read` matches `self._optcre` natively only when it knows the
//     pattern, and a parser created with custom `delimiters=` compiles its
//     own.  `re.compile` caches, so equal delimiters give the same object.
// (b) A bounded list (oldest dropped first) of compiled patterns and their
//     delimiter strings; no parser or document is kept alive.
pyrust_core::gil_local! {
    static CUSTOM_PATTERNS: std::cell::RefCell<Vec<std::rc::Rc<CustomPattern>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

const CUSTOM_PATTERN_LIMIT: usize = 64;

fn remember_custom_pattern(pattern: Value, delimiters: Vec<Vec<u32>>, nv: bool) {
    CUSTOM_PATTERNS.with(|all| {
        let mut all = all.borrow_mut();
        if all.iter().any(|p| p.pattern.is_identical_to(&pattern)) {
            return;
        }
        if all.len() >= CUSTOM_PATTERN_LIMIT {
            all.remove(0);
        }
        all.push(std::rc::Rc::new(CustomPattern {
            pattern,
            delimiters,
            nv,
        }));
    });
}

/// The delimiters (and whether values are optional) of a known `_optcre`.
pub(super) fn option_pattern(pattern: &Value) -> Option<(Vec<Vec<u32>>, bool)> {
    let default = || vec![vec![u32::from(b'=')], vec![u32::from(b':')]];
    if super::support::is_stock(pattern, |g| &g.optcre) {
        return Some((default(), false));
    }
    if super::support::is_stock(pattern, |g| &g.optcre_nv) {
        return Some((default(), true));
    }
    CUSTOM_PATTERNS.with(|all| {
        all.borrow()
            .iter()
            .find(|p| p.pattern.is_identical_to(pattern))
            .map(|p| (p.delimiters.clone(), p.nv))
    })
}

/// `tuple(value)`.
fn to_tuple(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if value.is_tuple() {
        return Ok(value.clone());
    }
    call_builtin(interp, "tuple", std::slice::from_ref(value))
}

/// `delimiters == ('=', ':')`.
fn is_default_delimiters(interp: &mut Interpreter, delimiters: &Value) -> Result<bool> {
    if let Some(items) = delimiters.as_tuple()
        && items.iter().all(Value::is_str)
    {
        return Ok(items.len() == 2
            && items[0].as_str() == Some("=")
            && items[1].as_str() == Some(":"));
    }
    let default = Value::tuple(vec![Value::string("="), Value::string(":")]);
    equals(interp, delimiters, &default)
}

/// `RawConfigParser.__init__(...)`.
pub(super) fn init(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_INIT, call_args)?;
    let this = b.or_none(0);
    let generation = generation_for(&this)?;
    let defaults = b.or_none(1);
    let dict_type = b.or_value(2, &generation.dict_type);
    let allow_no_value = b.or(3, || Value::bool_(false));
    let delimiters = b.or_value(4, &generation.default_delimiters);
    let comment_prefixes = b.or_value(5, &generation.default_comment_prefixes);
    let inline_comment_prefixes = b.or_none(6);
    let strict = b.or(7, || Value::bool_(true));
    let empty_lines_in_values = b.or(8, || Value::bool_(true));
    let default_section = b.or_value(9, &generation.defaultsect);
    let interpolation = b.or_value(10, &generation.unset);
    let converters = b.or_value(11, &generation.unset);

    set_attr(interp, &this, "_dict", dict_type)?;
    let sections = new_section_dict(interp, &this)?;
    set_attr(interp, &this, "_sections", sections)?;
    let defaults_dict = new_section_dict(interp, &this)?;
    set_attr(interp, &this, "_defaults", defaults_dict)?;
    let converter_mapping = generation.global("ConverterMapping")?;
    let converter_mapping = call(interp, converter_mapping, std::slice::from_ref(&this))?;
    set_attr(interp, &this, "_converters", converter_mapping)?;
    let proxies = new_section_dict(interp, &this)?;
    set_attr(interp, &this, "_proxies", proxies)?;
    let proxy = new_proxy(interp, &this, &default_section)?;
    let proxies = attr(interp, &this, "_proxies")?;
    setitem(interp, &proxies, default_section.clone(), proxy)?;
    let delimiters_tuple = to_tuple(interp, &delimiters)?;
    set_attr(interp, &this, "_delimiters", delimiters_tuple)?;
    if is_default_delimiters(interp, &delimiters)? {
        let name = if truthy(interp, &allow_no_value)? {
            "OPTCRE_NV"
        } else {
            "OPTCRE"
        };
        let optcre = attr(interp, &this, name)?;
        set_attr(interp, &this, "_optcre", optcre)?;
    } else {
        let (d, native) = escape_join(interp, &generation, &delimiters)?;
        let nv = truthy(interp, &allow_no_value)?;
        let template = attr(interp, &this, if nv { "_OPT_NV_TMPL" } else { "_OPT_TMPL" })?;
        let stock_template = if nv {
            &generation.opt_nv_tmpl
        } else {
            &generation.opt_tmpl
        };
        let is_stock_template = template.is_identical_to(stock_template);
        let pattern = match (template.as_str(), d.as_str()) {
            (Some(tmpl), Some(delim)) if is_stock_template => {
                Value::string(tmpl.replacen("{delim}", delim, 1))
            }
            _ => {
                let format = interp.get_attr(&template, "format")?;
                call_kw(interp, format, &[], &[("delim", d.clone())])?
            }
        };
        let re = generation.global("re")?;
        let compile = interp.get_attr(&re, "compile")?;
        let verbose = interp.get_attr(&re, "VERBOSE")?;
        let compiled = call(interp, compile, &[pattern, verbose])?;
        if is_stock_template && let Some(native) = native {
            remember_custom_pattern(compiled.clone(), native, nv);
        }
        set_attr(interp, &this, "_optcre", compiled)?;
    }
    let comment_prefixes = if truthy(interp, &comment_prefixes)? {
        comment_prefixes
    } else {
        Value::tuple(Vec::new())
    };
    let comment_prefixes = to_tuple(interp, &comment_prefixes)?;
    set_attr(interp, &this, "_comment_prefixes", comment_prefixes)?;
    let inline_comment_prefixes = if truthy(interp, &inline_comment_prefixes)? {
        inline_comment_prefixes
    } else {
        Value::tuple(Vec::new())
    };
    let inline_comment_prefixes = to_tuple(interp, &inline_comment_prefixes)?;
    set_attr(
        interp,
        &this,
        "_inline_comment_prefixes",
        inline_comment_prefixes,
    )?;
    set_attr(interp, &this, "_strict", strict)?;
    set_attr(interp, &this, "_allow_no_value", allow_no_value)?;
    set_attr(
        interp,
        &this,
        "_empty_lines_in_values",
        empty_lines_in_values,
    )?;
    set_attr(interp, &this, "default_section", default_section)?;
    set_attr(interp, &this, "_interpolation", interpolation)?;
    let current = attr(interp, &this, "_interpolation")?;
    if generation.is_unset(&current) {
        let default = attr(interp, &this, "_DEFAULT_INTERPOLATION")?;
        set_attr(interp, &this, "_interpolation", default)?;
    }
    let current = attr(interp, &this, "_interpolation")?;
    if current.is_none() {
        let class = generation.global("Interpolation")?;
        let plain = call(interp, class, &[])?;
        set_attr(interp, &this, "_interpolation", plain)?;
    }
    let current = attr(interp, &this, "_interpolation")?;
    let class = generation.global("Interpolation")?;
    if !isinstance(interp, &current, &class)? {
        let current = attr(interp, &this, "_interpolation")?;
        let shown = type_str(interp, &current)?;
        return Err(type_error(format!(
            "interpolation= must be None or an instance of Interpolation; got an object of type \
             {shown}"
        )));
    }
    if !generation.is_unset(&converters) {
        let mapping = attr(interp, &this, "_converters")?;
        call_method(interp, &mapping, "update", &[converters])?;
    }
    if truthy(interp, &defaults)? {
        call_read_defaults(interp, &this, &defaults)?;
    }
    Ok(Value::none())
}

// --- simple accessors ---------------------------------------------------------------

/// `RawConfigParser.defaults(self)`.
pub(super) fn defaults(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_DEFAULTS, a)?;
    let this = b.or_none(0);
    attr(interp, &this, "_defaults")
}

/// `list(self._sections.keys())`.
fn sections_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let sections = attr(interp, this, "_sections")?;
    if let Some(keys) = dict_keys(&sections) {
        return Ok(Value::list(keys));
    }
    let keys = call_method(interp, &sections, "keys", &[])?;
    Ok(Value::list(collect(interp, &keys)?))
}

/// `RawConfigParser.sections(self)`.
pub(super) fn sections(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_SECTIONS, a)?;
    let this = b.or_none(0);
    sections_impl(interp, &this)
}

fn add_section_impl(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<()> {
    let _frame = frame(interp)?;
    let default_section = attr(interp, this, "default_section")?;
    if equals(interp, section, &default_section)? {
        let msg = match section.as_str() {
            Some(_) => Value::string(format!(
                "Invalid section name: {}",
                repr_of(interp, section)?
            )),
            None => percent(interp, "Invalid section name: %r", section.clone())?,
        };
        return Err(value_error(str_text(&msg).unwrap_or_default()));
    }
    let sections = attr(interp, this, "_sections")?;
    if contains(interp, &sections, section)? {
        let generation = generation_for(this)?;
        return Err(raise_global(
            interp,
            &generation,
            "DuplicateSectionError",
            std::slice::from_ref(section),
        ));
    }
    let fresh = new_section_dict(interp, this)?;
    let sections = attr(interp, this, "_sections")?;
    setitem(interp, &sections, section.clone(), fresh)?;
    let proxy = new_proxy(interp, this, section)?;
    let proxies = attr(interp, this, "_proxies")?;
    setitem(interp, &proxies, section.clone(), proxy)
}

/// `RawConfigParser.add_section(self, section)`.
pub(super) fn add_section(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_ADD_SECTION, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    add_section_impl(interp, &this, &section)?;
    Ok(Value::none())
}

fn cp_add_section_impl(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<()> {
    let _frame = frame(interp)?;
    call_validate(interp, this, &[("section", section.clone())])?;
    // super().add_section(section)
    let generation = generation_for(this)?;
    let below = generation
        .class("ConfigParser")
        .cloned()
        .ok_or_else(|| PyError::runtime("configparser: missing ConfigParser".into()))?;
    match resolve_super(interp, this, &below, "add_section")? {
        Resolved::Native(Id::AddSection) => add_section_impl(interp, this, section),
        Resolved::Native(Id::CpAddSection) => cp_add_section_impl(interp, this, section),
        Resolved::Native(_) => Err(PyError::runtime(
            "configparser: unexpected add_section".into(),
        )),
        Resolved::Python(callee) => {
            call(interp, callee, std::slice::from_ref(section))?;
            Ok(())
        }
    }
}

/// `ConfigParser.add_section(self, section)`.
pub(super) fn cp_add_section(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CP_ADD_SECTION, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    cp_add_section_impl(interp, &this, &section)?;
    Ok(Value::none())
}

fn has_section_impl(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<bool> {
    let _frame = frame(interp)?;
    let sections = attr(interp, this, "_sections")?;
    contains(interp, &sections, section)
}

/// `RawConfigParser.has_section(self, section)`.
pub(super) fn has_section(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_HAS_SECTION, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    Ok(Value::bool_(has_section_impl(interp, &this, &section)?))
}

fn options_impl(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<Value> {
    let _frame = frame(interp)?;
    // opts = self._sections[section].copy()
    let sections = attr(interp, this, "_sections")?;
    let sect = match try_getitem(interp, &sections, section)? {
        Ok(found) => found,
        Err(key_error) => {
            let generation = generation_for(this)?;
            return Err(no_section_from_none(
                interp,
                &generation,
                section,
                key_error,
            ));
        }
    };
    let defaults = attr(interp, this, "_defaults")?;
    if let (Some(entries), Some(default_entries)) = (
        super::support::dict_entries(&sect),
        super::support::dict_entries(&defaults),
    ) {
        // opts.update(self._defaults); list(opts.keys())
        let opts = new_dict();
        for (key, value) in entries.into_iter().chain(default_entries) {
            setitem(interp, &opts, key, value)?;
        }
        return Ok(Value::list(dict_keys(&opts).unwrap_or_default()));
    }
    let opts = call_method(interp, &sect, "copy", &[])?;
    call_method(interp, &opts, "update", &[defaults])?;
    let keys = call_method(interp, &opts, "keys", &[])?;
    Ok(Value::list(collect(interp, &keys)?))
}

/// `RawConfigParser.options(self, section)`.
pub(super) fn options(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_OPTIONS, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    options_impl(interp, &this, &section)
}

// --- reading ----------------------------------------------------------------------------

/// `with <context> as value: body(value)`.
fn with_context<T>(
    interp: &mut Interpreter,
    context: Value,
    body: impl FnOnce(&mut Interpreter, &Value) -> Result<T>,
) -> Result<Option<T>> {
    let enter = interp.get_attr(&context, "__enter__")?;
    let exit = interp.get_attr(&context, "__exit__")?;
    let value = call(interp, enter, &[])?;
    match body(interp, &value) {
        Ok(result) => {
            call(interp, exit, &[Value::none(), Value::none(), Value::none()])?;
            Ok(Some(result))
        }
        Err(err) => {
            let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
                return Err(err);
            };
            let exc_type = call_builtin(interp, "type", std::slice::from_ref(&exc))?;
            let tb = interp
                .get_attr(&exc, "__traceback__")
                .unwrap_or_else(|_| Value::none());
            let suppress = call(interp, exit, &[exc_type, exc.clone(), tb])?;
            if truthy(interp, &suppress)? {
                Ok(None)
            } else {
                Err(PyError::raised(exc))
            }
        }
    }
}

/// `io.text_encoding(encoding)`: the module's own when `io` provides one,
/// otherwise `_io.text_encoding`'s behaviour (`"utf-8"` in UTF-8 mode, else
/// `"locale"`, with an `EncodingWarning` under `-X warn_default_encoding`).
fn text_encoding(interp: &mut Interpreter, io: &Value, encoding: Value) -> Result<Value> {
    let io = io.clone();
    let found = try_except(
        interp,
        |interp| interp.get_attr(&io, "text_encoding"),
        |_, err| err.class_name_is("AttributeError"),
    )?;
    if let Ok(text_encoding) = found {
        return call(interp, text_encoding, &[encoding]);
    }
    if !encoding.is_none() {
        return Ok(encoding);
    }
    let sys = interp.load_module("sys")?;
    let flags = interp.get_attr(&sys, "flags")?;
    let warn_default = interp.get_attr(&flags, "warn_default_encoding")?;
    if truthy(interp, &warn_default)? {
        let warnings = interp.load_module("warnings")?;
        let warn = interp.get_attr(&warnings, "warn")?;
        let category = crate::interpreter::lookup_exc_class("EncodingWarning")
            .map(Value::py_class)
            .unwrap_or_else(Value::none);
        call(
            interp,
            warn,
            &[
                Value::string("'encoding' argument not specified"),
                category,
                Value::int(1),
            ],
        )?;
    }
    let utf8_mode = interp.get_attr(&flags, "utf8_mode")?;
    Ok(Value::string(if truthy(interp, &utf8_mode)? {
        "utf-8"
    } else {
        "locale"
    }))
}

/// `RawConfigParser.read(self, filenames, encoding=None)`.
pub(super) fn read_files(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_READ, a)?;
    let this = b.or_none(0);
    let mut filenames = b.or_none(1);
    let encoding = b.or_none(2);
    let generation = generation_for(&this)?;
    let os = generation.global("os")?;
    let path_like = interp.get_attr(&os, "PathLike")?;
    let single = if filenames.is_str() {
        true
    } else {
        let builtins = interp.load_module("builtins")?;
        let str_type = interp.get_attr(&builtins, "str")?;
        let bytes_type = interp.get_attr(&builtins, "bytes")?;
        let kinds = Value::tuple(vec![str_type, bytes_type, path_like.clone()]);
        isinstance(interp, &filenames, &kinds)?
    };
    if single {
        filenames = Value::list(vec![filenames]);
    }
    let io = generation.global("io")?;
    let encoding = text_encoding(interp, &io, encoding)?;
    let mut read_ok = Vec::new();
    let iter = PyIter::new(interp, &filenames)?;
    while let Some(filename) = iter.next(interp)? {
        let outcome = try_except(
            interp,
            |interp| {
                let open = Value::builtin_function("open");
                let fp = call_kw(
                    interp,
                    open,
                    std::slice::from_ref(&filename),
                    &[("encoding", encoding.clone())],
                )?;
                with_context(interp, fp, |interp, fp| {
                    call_read(interp, &this, fp, &filename)
                })
            },
            |_, err| err.class_name_is("OSError"),
        )?;
        if outcome.is_err() {
            continue;
        }
        let filename = if isinstance(interp, &filename, &path_like)? {
            let fspath = interp.get_attr(&os, "fspath")?;
            call(interp, fspath, &[filename])?
        } else {
            filename
        };
        read_ok.push(filename);
    }
    Ok(Value::list(read_ok))
}

fn read_file_impl(interp: &mut Interpreter, this: &Value, f: &Value, source: Value) -> Result<()> {
    let _frame = frame(interp)?;
    let source = if source.is_none() {
        let f = f.clone();
        match try_except(
            interp,
            |interp| interp.get_attr(&f, "name"),
            |_, err| err.class_name_is("AttributeError"),
        )? {
            Ok(name) => name,
            Err(_) => Value::string("<???>"),
        }
    } else {
        source
    };
    call_read(interp, this, f, &source)
}

/// `RawConfigParser.read_file(self, f, source=None)`.
pub(super) fn read_file(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_READ_FILE, a)?;
    let this = b.or_none(0);
    let f = b.or_none(1);
    let source = b.or_none(2);
    read_file_impl(interp, &this, &f, source)?;
    Ok(Value::none())
}

/// `RawConfigParser.read_string(self, string, source='<string>')`.
pub(super) fn read_string(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_READ_STRING, a)?;
    let this = b.or_none(0);
    let string = b.or_none(1);
    let source = b.or(2, || Value::string("<string>"));
    let generation = generation_for(&this)?;
    let io = generation.global("io")?;
    let string_io = interp.get_attr(&io, "StringIO")?;
    // Reading an exact `str` through the native `read_file` and `_read`
    // needs no `io.StringIO`: nothing else can observe the file object.
    if string.is_str()
        && string_io.is_identical_to(&generation.string_io)
        && matches!(
            resolve(interp, &this, "read_file")?,
            Resolved::Native(Id::ReadFile)
        )
        && matches!(
            resolve(interp, &this, "_read")?,
            Resolved::Native(Id::ReadPrivate)
        )
    {
        let _read_file_frame = frame(interp)?;
        let source = if source.is_none() {
            Value::string("<???>")
        } else {
            source
        };
        read::read_impl(interp, &this, read::Lines::Native(string, 0), &source)?;
        return Ok(Value::none());
    }
    let sfile = call(interp, string_io, &[string])?;
    match resolve(interp, &this, "read_file")? {
        Resolved::Native(Id::ReadFile) => read_file_impl(interp, &this, &sfile, source)?,
        other => {
            let callee = callable(interp, &this, "read_file", other)?;
            call(interp, callee, &[sfile, source])?;
        }
    }
    Ok(Value::none())
}

fn read_dict_impl(
    interp: &mut Interpreter,
    this: &Value,
    dictionary: &Value,
    source: &Value,
) -> Result<()> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let elements_added = new_set();
    let mut sections = Items::of(interp, dictionary)?;
    while let Some((section, keys)) = sections.next(interp)? {
        let section = to_str(interp, &section)?;
        let added = try_except(
            interp,
            |interp| call_add_section(interp, this, &section),
            |interp, err| {
                err.class_name_is("ValueError")
                    || matches_globals(interp, &generation, err, &["DuplicateSectionError"])
            },
        )?;
        if let Err(err) = added {
            let strict = attr(interp, this, "_strict")?;
            if truthy(interp, &strict)? && contains(interp, &elements_added, &section)? {
                return Err(err);
            }
        }
        set_add(interp, &elements_added, section.clone())?;
        let mut options = Items::of(interp, &keys)?;
        while let Some((key, value)) = options.next(interp)? {
            let key = to_str(interp, &key)?;
            let key = optionxform(interp, this, key)?;
            let value = if value.is_none() {
                value
            } else {
                to_str(interp, &value)?
            };
            let strict = attr(interp, this, "_strict")?;
            let pair = Value::tuple(vec![section.clone(), key.clone()]);
            if truthy(interp, &strict)? && contains(interp, &elements_added, &pair)? {
                return Err(raise_global(
                    interp,
                    &generation,
                    "DuplicateOptionError",
                    &[section.clone(), key.clone(), source.clone()],
                ));
            }
            set_add(interp, &elements_added, pair)?;
            call_set(interp, this, &section, &key, value)?;
        }
    }
    Ok(())
}

/// `RawConfigParser.read_dict(self, dictionary, source='<dict>')`.
pub(super) fn read_dict(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_READ_DICT, a)?;
    let this = b.or_none(0);
    let dictionary = b.or_none(1);
    let source = b.or(2, || Value::string("<dict>"));
    read_dict_impl(interp, &this, &dictionary, &source)?;
    Ok(Value::none())
}

// --- getters ----------------------------------------------------------------------------

/// `RawConfigParser.get(self, section, option, *, raw=False, vars=None,
/// fallback=_UNSET)`.
pub(super) fn get_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: Value,
    option: Value,
    raw: Value,
    vars: Value,
    fallback: Value,
) -> Result<Value> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let unified = try_except(
        interp,
        |interp| call_unify(interp, this, &section, &vars),
        |interp, err| matches_globals(interp, &generation, err, &["NoSectionError"]),
    )?;
    let d = match unified {
        Ok(d) => d,
        Err(err) => {
            if generation.is_unset(&fallback) {
                return Err(err);
            }
            return Ok(fallback);
        }
    };
    let option = optionxform(interp, this, option)?;
    let value = match d.try_get(interp, &option)? {
        Ok(value) => value,
        Err(key_error) => {
            if generation.is_unset(&fallback) {
                let exc = raise_global(
                    interp,
                    &generation,
                    "NoOptionError",
                    &[option.clone(), section.clone()],
                );
                return Err(chain(interp, exc, key_error, false));
            }
            return Ok(fallback);
        }
    };
    if truthy(interp, &raw)? || value.is_none() {
        return Ok(value);
    }
    interpolation::before_get(interp, this, &section, &option, value, &d)
}

/// `RawConfigParser.get(...)` called from Python.
pub(super) fn get_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_GET, a)?;
    let this = b.or_none(0);
    let generation = generation_for(&this)?;
    let section = b.or_none(1);
    let option = b.or_none(2);
    let raw = b.or(3, || Value::bool_(false));
    let vars = b.or_none(4);
    let fallback = b.or_value(5, &generation.unset);
    get_impl(interp, &this, section, option, raw, vars, fallback)
}

/// `RawConfigParser._get(self, section, conv, option, **kwargs)`:
/// `conv(self.get(section, option, **kwargs))`.
fn get_private_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    conv: Value,
    option: &Value,
    kwargs: Vec<(String, Value)>,
) -> Result<Value> {
    let _frame = frame(interp)?;
    let value = call_get(interp, this, section, option, kwargs)?;
    call(interp, conv, &[value])
}

/// `RawConfigParser._get(...)` called from Python.
pub(super) fn get_private(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_GET_PRIVATE, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    let conv = b.or_none(2);
    let option = b.or_none(3);
    let kwargs = std::mem::take(&mut b.var_kw);
    get_private_impl(interp, &this, &section, conv, &option, kwargs)
}

/// `RawConfigParser._get_conv(self, section, option, conv, *, raw=False,
/// vars=None, fallback=_UNSET, **kwargs)`.
#[allow(clippy::too_many_arguments)]
fn get_conv_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
    conv: Value,
    raw: Value,
    vars: Value,
    fallback: Value,
    kwargs: Vec<(String, Value)>,
) -> Result<Value> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let outcome = try_except(
        interp,
        |interp| {
            // self._get(section, conv, option, raw=raw, vars=vars, **kwargs)
            let mut kw = vec![("raw".to_string(), raw), ("vars".to_string(), vars)];
            match resolve(interp, this, "_get")? {
                Resolved::Native(Id::GetPrivate) => {
                    if let Some((name, _)) = kwargs
                        .iter()
                        .find(|(name, _)| name == "raw" || name == "vars")
                    {
                        return Err(type_error(format!(
                            "RawConfigParser._get() got multiple values for keyword argument \
                             '{name}'"
                        )));
                    }
                    kw.extend(kwargs);
                    get_private_impl(interp, this, section, conv, option, kw)
                }
                other => {
                    let callee = callable(interp, this, "_get", other)?;
                    let kw: Vec<(&str, Value)> =
                        kw.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                    call_kw_extra(
                        interp,
                        callee,
                        &[section.clone(), conv, option.clone()],
                        &kw,
                        &kwargs,
                    )
                }
            }
        },
        |interp, err| {
            matches_globals(
                interp,
                &generation,
                err,
                &["NoSectionError", "NoOptionError"],
            )
        },
    )?;
    match outcome {
        Ok(value) => Ok(value),
        Err(err) => {
            if generation.is_unset(&fallback) {
                Err(err)
            } else {
                Ok(fallback)
            }
        }
    }
}

/// The bound arguments of `getint` / `getfloat` / `getboolean` /
/// `_get_conv`.
struct ConvArgs {
    this: Value,
    section: Value,
    option: Value,
    raw: Value,
    vars: Value,
    fallback: Value,
    kwargs: Vec<(String, Value)>,
}

fn bind_conv(
    a: &[ExpandedCallArg],
    sig: &args::Sig,
    conv_slot: bool,
) -> Result<(ConvArgs, Option<Value>)> {
    let mut b = bind(sig, a)?;
    let this = b.or_none(0);
    let generation = generation_for(&this)?;
    let section = b.or_none(1);
    let option = b.or_none(2);
    let (conv, base) = if conv_slot {
        (Some(b.or_none(3)), 4)
    } else {
        (None, 3)
    };
    let raw = b.or(base, || Value::bool_(false));
    let vars = b.or_none(base + 1);
    let fallback = b.or_value(base + 2, &generation.unset);
    let kwargs = std::mem::take(&mut b.var_kw);
    Ok((
        ConvArgs {
            this,
            section,
            option,
            raw,
            vars,
            fallback,
            kwargs,
        },
        conv,
    ))
}

/// `self._get_conv(section, option, conv, raw=raw, vars=vars,
/// fallback=fallback, **kwargs)`.
fn call_get_conv(interp: &mut Interpreter, c: ConvArgs, conv: Value) -> Result<Value> {
    match resolve(interp, &c.this, "_get_conv")? {
        Resolved::Native(Id::GetConv) => get_conv_impl(
            interp, &c.this, &c.section, &c.option, conv, c.raw, c.vars, c.fallback, c.kwargs,
        ),
        other => {
            let callee = callable(interp, &c.this, "_get_conv", other)?;
            call_kw_extra(
                interp,
                callee,
                &[c.section, c.option, conv],
                &[("raw", c.raw), ("vars", c.vars), ("fallback", c.fallback)],
                &c.kwargs,
            )
        }
    }
}

/// `RawConfigParser._get_conv(...)` called from Python.
pub(super) fn get_conv(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let (c, conv) = bind_conv(a, &args::RCP_GET_CONV, true)?;
    let conv = conv.unwrap_or_else(Value::none);
    get_conv_impl(
        interp, &c.this, &c.section, &c.option, conv, c.raw, c.vars, c.fallback, c.kwargs,
    )
}

/// `RawConfigParser.getint(...)`.
pub(super) fn getint(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let (c, _) = bind_conv(a, &args::RCP_GETINT, false)?;
    let generation = generation_for(&c.this)?;
    call_get_conv(interp, c, generation.int_type.clone())
}

/// `RawConfigParser.getfloat(...)`.
pub(super) fn getfloat(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let (c, _) = bind_conv(a, &args::RCP_GETFLOAT, false)?;
    let generation = generation_for(&c.this)?;
    call_get_conv(interp, c, generation.float_type.clone())
}

/// `RawConfigParser.getboolean(...)`.
pub(super) fn getboolean(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let (c, _) = bind_conv(a, &args::RCP_GETBOOLEAN, false)?;
    let conv = interp.get_attr(&c.this, "_convert_to_boolean")?;
    call_get_conv(interp, c, conv)
}

/// `RawConfigParser.items(self, section=_UNSET, raw=False, vars=None)` for
/// a given section.
pub(super) fn items_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: Value,
    raw: Value,
    vars: Value,
) -> Result<Value> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    if generation.is_unset(&section) {
        // return super().items()
        let below = generation
            .class("RawConfigParser")
            .cloned()
            .ok_or_else(|| PyError::runtime("configparser: missing RawConfigParser".into()))?;
        let callee = match resolve_super(interp, this, &below, "items")? {
            Resolved::Python(callee) => callee,
            Resolved::Native(_) => {
                return Err(PyError::runtime("configparser: unexpected items".into()));
            }
        };
        return call(interp, callee, &[]);
    }
    // d = self._defaults.copy()
    let defaults = attr(interp, this, "_defaults")?;
    let d = call_method(interp, &defaults, "copy", &[])?;
    // d.update(self._sections[section])
    let sections = attr(interp, this, "_sections")?;
    match try_getitem(interp, &sections, &section)? {
        Ok(sect) => {
            call_method(interp, &d, "update", &[sect])?;
        }
        Err(key_error) => {
            let default_section = attr(interp, this, "default_section")?;
            if not_equals(interp, &section, &default_section)? {
                let exc = raise_global(
                    interp,
                    &generation,
                    "NoSectionError",
                    std::slice::from_ref(&section),
                );
                return Err(chain(interp, exc, key_error, false));
            }
        }
    }
    let orig_keys = match dict_keys(&d) {
        Some(keys) => keys,
        None => {
            let keys = call_method(interp, &d, "keys", &[])?;
            collect(interp, &keys)?
        }
    };
    if truthy(interp, &vars)? {
        let mut entries = Items::of(interp, &vars)?;
        while let Some((key, value)) = entries.next(interp)? {
            let key = optionxform(interp, this, key)?;
            setitem(interp, &d, key, value)?;
        }
    }
    let raw = truthy(interp, &raw)?;
    let map = Map::Object(d.clone());
    let mut out = Vec::with_capacity(orig_keys.len());
    for option in orig_keys {
        let value = getitem(interp, &d, &option)?;
        let value = if raw {
            value
        } else {
            interpolation::before_get(interp, this, &section, &option, value, &map)?
        };
        out.push(Value::tuple(vec![option, value]));
    }
    Ok(Value::list(out))
}

/// `RawConfigParser.items(...)` called from Python.
pub(super) fn items(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_ITEMS, a)?;
    let this = b.or_none(0);
    let generation = generation_for(&this)?;
    let section = b.or_value(1, &generation.unset);
    let raw = b.or(2, || Value::bool_(false));
    let vars = b.or_none(3);
    items_impl(interp, &this, section, raw, vars)
}

/// `RawConfigParser.popitem(self)`.
pub(super) fn popitem(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_POPITEM, a)?;
    let this = b.or_none(0);
    // for key in self.sections():
    let names = match resolve(interp, &this, "sections")? {
        Resolved::Native(Id::Sections) => sections_impl(interp, &this)?,
        other => {
            let callee = callable(interp, &this, "sections", other)?;
            call(interp, callee, &[])?
        }
    };
    let iter = PyIter::new(interp, &names)?;
    if let Some(key) = iter.next(interp)? {
        let value = dunder_getitem(interp, &this, &key)?;
        dunder_delitem(interp, &this, &key)?;
        return Ok(Value::tuple(vec![key, value]));
    }
    let key_error = crate::interpreter::lookup_exc_class("KeyError")
        .ok_or_else(|| PyError::runtime("configparser: missing KeyError".into()))?;
    let exc = call(interp, Value::py_class(key_error), &[])?;
    Err(PyError::raised(exc))
}

/// `RawConfigParser.optionxform(self, optionstr)`.
pub(super) fn optionxform_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_OPTIONXFORM, a)?;
    let _this = b.or_none(0);
    let optionstr = b.or_none(1);
    lower(interp, &optionstr)
}

fn has_option_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
) -> Result<bool> {
    let _frame = frame(interp)?;
    if is_default_or_empty(interp, this, section)? {
        let option = optionxform(interp, this, option.clone())?;
        let defaults = attr(interp, this, "_defaults")?;
        return contains(interp, &defaults, &option);
    }
    let sections = attr(interp, this, "_sections")?;
    if !contains(interp, &sections, section)? {
        return Ok(false);
    }
    let option = optionxform(interp, this, option.clone())?;
    let sections = attr(interp, this, "_sections")?;
    let sect = getitem(interp, &sections, section)?;
    if contains(interp, &sect, &option)? {
        return Ok(true);
    }
    let defaults = attr(interp, this, "_defaults")?;
    contains(interp, &defaults, &option)
}

/// `RawConfigParser.has_option(self, section, option)`.
pub(super) fn has_option(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_HAS_OPTION, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    let option = b.or_none(2);
    Ok(Value::bool_(has_option_impl(
        interp, &this, &section, &option,
    )?))
}

fn set_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
    value: Value,
) -> Result<()> {
    let _frame = frame(interp)?;
    let value = if truthy(interp, &value)? {
        interpolation::before_set(interp, this, section, option, value)?
    } else {
        value
    };
    let sectdict = if is_default_or_empty(interp, this, section)? {
        attr(interp, this, "_defaults")?
    } else {
        section_dict(interp, this, section)?
    };
    let key = optionxform(interp, this, option.clone())?;
    setitem(interp, &sectdict, key, value)
}

/// `RawConfigParser.set(self, section, option, value=None)`.
pub(super) fn set(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_SET, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    let option = b.or_none(2);
    let value = b.or_none(3);
    set_impl(interp, &this, &section, &option, value)?;
    Ok(Value::none())
}

fn cp_set_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
    value: Value,
) -> Result<()> {
    let _frame = frame(interp)?;
    call_validate(
        interp,
        this,
        &[("option", option.clone()), ("value", value.clone())],
    )?;
    // super().set(section, option, value)
    let generation = generation_for(this)?;
    let below = generation
        .class("ConfigParser")
        .cloned()
        .ok_or_else(|| PyError::runtime("configparser: missing ConfigParser".into()))?;
    match resolve_super(interp, this, &below, "set")? {
        Resolved::Native(Id::Set) => set_impl(interp, this, section, option, value),
        Resolved::Native(Id::CpSet) => cp_set_impl(interp, this, section, option, value),
        Resolved::Native(_) => Err(PyError::runtime("configparser: unexpected set".into())),
        Resolved::Python(callee) => {
            call(interp, callee, &[section.clone(), option.clone(), value])?;
            Ok(())
        }
    }
}

/// `ConfigParser.set(self, section, option, value=None)`.
pub(super) fn cp_set(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CP_SET, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    let option = b.or_none(2);
    let value = b.or_none(3);
    cp_set_impl(interp, &this, &section, &option, value)?;
    Ok(Value::none())
}

// --- writing -------------------------------------------------------------------------------

/// `self._write_section(fp, section_name, section_items, delimiter)`.
fn call_write_section(
    interp: &mut Interpreter,
    this: &Value,
    fp: &Value,
    name: &Value,
    section_items: Value,
    delimiter: &Value,
) -> Result<()> {
    match resolve(interp, this, "_write_section")? {
        Resolved::Native(Id::WriteSection) => {
            write_section_impl(interp, this, fp, name, &section_items, delimiter)
        }
        other => {
            let callee = callable(interp, this, "_write_section", other)?;
            call(
                interp,
                callee,
                &[fp.clone(), name.clone(), section_items, delimiter.clone()],
            )?;
            Ok(())
        }
    }
}

/// `RawConfigParser.write(self, fp, space_around_delimiters=True)`.
pub(super) fn write(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_WRITE, a)?;
    let this = b.or_none(0);
    let fp = b.or_none(1);
    let spaced = b.or(2, || Value::bool_(true));
    let delimiters = attr(interp, &this, "_delimiters")?;
    let first = getitem(interp, &delimiters, &Value::int(0))?;
    let d = if truthy(interp, &spaced)? {
        Value::string(format!(" {} ", format_of(interp, &first)?))
    } else {
        first
    };
    let defaults = attr(interp, &this, "_defaults")?;
    if truthy(interp, &defaults)? {
        let name = attr(interp, &this, "default_section")?;
        let defaults = attr(interp, &this, "_defaults")?;
        let entries = call_method(interp, &defaults, "items", &[])?;
        call_write_section(interp, &this, &fp, &name, entries, &d)?;
    }
    let sections = attr(interp, &this, "_sections")?;
    let names = PyIter::new(interp, &sections)?;
    while let Some(section) = names.next(interp)? {
        let sections = attr(interp, &this, "_sections")?;
        let sect = getitem(interp, &sections, &section)?;
        let entries = call_method(interp, &sect, "items", &[])?;
        call_write_section(interp, &this, &fp, &section, entries, &d)?;
    }
    Ok(Value::none())
}

fn write_section_impl(
    interp: &mut Interpreter,
    this: &Value,
    fp: &Value,
    name: &Value,
    section_items: &Value,
    delimiter: &Value,
) -> Result<()> {
    let _frame = frame(interp)?;
    let header = format!("[{}]\n", format_of(interp, name)?);
    call_method(interp, fp, "write", &[Value::string(header)])?;
    let entries = PyIter::new(interp, section_items)?;
    while let Some(entry) = entries.next(interp)? {
        let (key, value) = super::support::unpack2(interp, &entry)?;
        let value = interpolation::before_write(interp, this, name, &key, value)?;
        let allow_no_value = attr(interp, this, "_allow_no_value")?;
        let value = if !value.is_none() || !truthy(interp, &allow_no_value)? {
            let text = to_str(interp, &value)?;
            let text = match text.as_str() {
                Some(s) => Value::string(s.replace('\n', "\n\t")),
                None => call_method(
                    interp,
                    &text,
                    "replace",
                    &[Value::string("\n"), Value::string("\n\t")],
                )?,
            };
            add(interp, delimiter, &text)?
        } else {
            Value::string("")
        };
        let line = format!(
            "{}{}\n",
            format_of(interp, &key)?,
            format_of(interp, &value)?
        );
        call_method(interp, fp, "write", &[Value::string(line)])?;
    }
    call_method(interp, fp, "write", &[Value::string("\n")])?;
    Ok(())
}

/// `RawConfigParser._write_section(self, fp, section_name, section_items,
/// delimiter)`.
pub(super) fn write_section(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_WRITE_SECTION, a)?;
    let this = b.or_none(0);
    let fp = b.or_none(1);
    let name = b.or_none(2);
    let entries = b.or_none(3);
    let delimiter = b.or_none(4);
    write_section_impl(interp, &this, &fp, &name, &entries, &delimiter)?;
    Ok(Value::none())
}

// --- removal ---------------------------------------------------------------------------------

fn remove_option_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
) -> Result<bool> {
    let _frame = frame(interp)?;
    let sectdict = if is_default_or_empty(interp, this, section)? {
        attr(interp, this, "_defaults")?
    } else {
        section_dict(interp, this, section)?
    };
    let option = optionxform(interp, this, option.clone())?;
    let existed = contains(interp, &sectdict, &option)?;
    if existed {
        delitem(interp, &sectdict, option)?;
    }
    Ok(existed)
}

/// `RawConfigParser.remove_option(self, section, option)`.
pub(super) fn remove_option(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_REMOVE_OPTION, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    let option = b.or_none(2);
    Ok(Value::bool_(remove_option_impl(
        interp, &this, &section, &option,
    )?))
}

fn remove_section_impl(interp: &mut Interpreter, this: &Value, section: &Value) -> Result<bool> {
    let _frame = frame(interp)?;
    let sections = attr(interp, this, "_sections")?;
    let existed = contains(interp, &sections, section)?;
    if existed {
        let sections = attr(interp, this, "_sections")?;
        delitem(interp, &sections, section.clone())?;
        let proxies = attr(interp, this, "_proxies")?;
        delitem(interp, &proxies, section.clone())?;
    }
    Ok(existed)
}

/// `RawConfigParser.remove_section(self, section)`.
pub(super) fn remove_section(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_REMOVE_SECTION, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    Ok(Value::bool_(remove_section_impl(interp, &this, &section)?))
}

// --- the mapping protocol ----------------------------------------------------------------

/// `self[key]`.
fn dunder_getitem(interp: &mut Interpreter, this: &Value, key: &Value) -> Result<Value> {
    if resolve_dunder(this, "__getitem__") == Some(Id::GetItem) {
        return getitem_impl(interp, this, key);
    }
    crate::builtin_modules::operator::getitem_value(interp, this.clone(), key.clone())
}

/// `del self[key]`.
fn dunder_delitem(interp: &mut Interpreter, this: &Value, key: &Value) -> Result<()> {
    if resolve_dunder(this, "__delitem__") == Some(Id::DelItem) {
        return delitem_impl(interp, this, key);
    }
    crate::builtin_modules::operator::delitem_value(interp, this.clone(), key.clone())
}

/// `key in self`.
fn dunder_contains(interp: &mut Interpreter, this: &Value, key: &Value) -> Result<bool> {
    if resolve_dunder(this, "__contains__") == Some(Id::Contains) {
        let result = contains_impl(interp, this, key)?;
        return truthy(interp, &result);
    }
    crate::builtin_modules::mp_rt::py_contains(interp, this.clone(), key.clone())
}

fn getitem_impl(interp: &mut Interpreter, this: &Value, key: &Value) -> Result<Value> {
    let _frame = frame(interp)?;
    let default_section = attr(interp, this, "default_section")?;
    if not_equals(interp, key, &default_section)? && !call_has_section(interp, this, key)? {
        return Err(PyError::key_error(key.clone()));
    }
    let proxies = attr(interp, this, "_proxies")?;
    getitem(interp, &proxies, key)
}

/// `RawConfigParser.__getitem__(self, key)`.
pub(super) fn getitem_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_GETITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    getitem_impl(interp, &this, &key)
}

/// `RawConfigParser.__setitem__(self, key, value)`.
pub(super) fn setitem_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_SETITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    let value = b.or_none(2);
    if dunder_contains(interp, &this, &key)?
        && dunder_getitem(interp, &this, &key)?.is_identical_to(&value)
    {
        return Ok(Value::none());
    }
    let default_section = attr(interp, &this, "default_section")?;
    if equals(interp, &key, &default_section)? {
        let defaults = attr(interp, &this, "_defaults")?;
        call_method(interp, &defaults, "clear", &[])?;
    } else {
        let sections = attr(interp, &this, "_sections")?;
        if contains(interp, &sections, &key)? {
            let sect = getitem(interp, &sections, &key)?;
            call_method(interp, &sect, "clear", &[])?;
        }
    }
    let wrapper = new_dict();
    setitem(interp, &wrapper, key, value)?;
    call_read_dict(interp, &this, wrapper)?;
    Ok(Value::none())
}

fn delitem_impl(interp: &mut Interpreter, this: &Value, key: &Value) -> Result<()> {
    let _frame = frame(interp)?;
    let default_section = attr(interp, this, "default_section")?;
    if equals(interp, key, &default_section)? {
        return Err(value_error("Cannot remove the default section."));
    }
    if !call_has_section(interp, this, key)? {
        return Err(PyError::key_error(key.clone()));
    }
    match resolve(interp, this, "remove_section")? {
        Resolved::Native(Id::RemoveSection) => {
            remove_section_impl(interp, this, key)?;
        }
        other => {
            let callee = callable(interp, this, "remove_section", other)?;
            call(interp, callee, std::slice::from_ref(key))?;
        }
    }
    Ok(())
}

/// `RawConfigParser.__delitem__(self, key)`.
pub(super) fn delitem_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_DELITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    delitem_impl(interp, &this, &key)?;
    Ok(Value::none())
}

/// `key == self.default_section or self.has_section(key)`.
fn contains_impl(interp: &mut Interpreter, this: &Value, key: &Value) -> Result<Value> {
    let _frame = frame(interp)?;
    let default_section = attr(interp, this, "default_section")?;
    let is_default = match (key.as_str(), default_section.as_str()) {
        (Some(a), Some(b)) => Value::bool_(a == b),
        _ => interp.eval_binary(key.clone(), crate::ast::BinaryOp::Eq, default_section)?,
    };
    if truthy(interp, &is_default)? {
        return Ok(is_default);
    }
    match resolve(interp, this, "has_section")? {
        Resolved::Native(Id::HasSection) => Ok(Value::bool_(has_section_impl(interp, this, key)?)),
        other => {
            let callee = callable(interp, this, "has_section", other)?;
            call(interp, callee, std::slice::from_ref(key))
        }
    }
}

/// `RawConfigParser.__contains__(self, key)`.
pub(super) fn contains_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_CONTAINS, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    contains_impl(interp, &this, &key)
}

/// `RawConfigParser.__len__(self)`: `len(self._sections) + 1`.
pub(super) fn len_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_LEN, a)?;
    let this = b.or_none(0);
    let sections = attr(interp, &this, "_sections")?;
    let n = len_of(interp, &sections)?;
    add(interp, &n, &Value::int(1))
}

/// `RawConfigParser.__iter__(self)`: `itertools.chain((self.default_section,),
/// self._sections.keys())`.
pub(super) fn iter_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_ITER, a)?;
    let this = b.or_none(0);
    let generation = generation_for(&this)?;
    let itertools = generation.global("itertools")?;
    let chain_fn = interp.get_attr(&itertools, "chain")?;
    let default_section = attr(interp, &this, "default_section")?;
    let sections = attr(interp, &this, "_sections")?;
    let keys = call_method(interp, &sections, "keys", &[])?;
    call(
        interp,
        chain_fn,
        &[Value::tuple(vec![default_section]), keys],
    )
}

// --- defaults, errors, values ------------------------------------------------------------

fn read_defaults_impl(interp: &mut Interpreter, this: &Value, defaults: &Value) -> Result<()> {
    let _frame = frame(interp)?;
    let mut entries = Items::of(interp, defaults)?;
    while let Some((key, value)) = entries.next(interp)? {
        let target = attr(interp, this, "_defaults")?;
        let key = optionxform(interp, this, key)?;
        setitem(interp, &target, key, value)?;
    }
    Ok(())
}

/// `RawConfigParser._read_defaults(self, defaults)`.
pub(super) fn read_defaults(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_READ_DEFAULTS, a)?;
    let this = b.or_none(0);
    let defaults = b.or_none(1);
    read_defaults_impl(interp, &this, &defaults)?;
    Ok(Value::none())
}

fn cp_read_defaults_impl(interp: &mut Interpreter, this: &Value, defaults: &Value) -> Result<()> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let hold = attr(interp, this, "_interpolation")?;
    let result = (|| -> Result<()> {
        let class = generation.global("Interpolation")?;
        let plain = call(interp, class, &[])?;
        set_attr(interp, this, "_interpolation", plain)?;
        let default_section = attr(interp, this, "default_section")?;
        let wrapper = new_dict();
        setitem(interp, &wrapper, default_section, defaults.clone())?;
        call_read_dict(interp, this, wrapper)
    })();
    let restored = set_attr(interp, this, "_interpolation", hold);
    result?;
    restored
}

/// `ConfigParser._read_defaults(self, defaults)`.
pub(super) fn cp_read_defaults(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CP_READ_DEFAULTS, a)?;
    let this = b.or_none(0);
    let defaults = b.or_none(1);
    cp_read_defaults_impl(interp, &this, &defaults)?;
    Ok(Value::none())
}

/// `RawConfigParser._handle_error(self, exc, fpname, lineno, line)`.
pub(super) fn handle_error_impl(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
    fpname: &Value,
    lineno: &Value,
    line: &Value,
) -> Result<Value> {
    let _frame = frame(interp)?;
    let exc = if truthy(interp, &exc)? {
        exc
    } else {
        let generation = generation_for(this)?;
        let class = generation.global("ParsingError")?;
        call(interp, class, std::slice::from_ref(fpname))?
    };
    let shown = Value::string(repr_of(interp, line)?);
    call_method(interp, &exc, "append", &[lineno.clone(), shown])?;
    Ok(exc)
}

/// `RawConfigParser._handle_error(...)` called from Python.
pub(super) fn handle_error(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_HANDLE_ERROR, a)?;
    let this = b.or_none(0);
    let exc = b.or_none(1);
    let fpname = b.or_none(2);
    let lineno = b.or_none(3);
    let line = b.or_none(4);
    handle_error_impl(interp, &this, exc, &fpname, &lineno, &line)
}

/// `RawConfigParser._unify_values(self, section, vars)`.
fn unify_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    vars: &Value,
) -> Result<Map> {
    let _frame = frame(interp)?;
    let generation = generation_for(this)?;
    let sections = attr(interp, this, "_sections")?;
    let sectiondict = match try_getitem(interp, &sections, section)? {
        Ok(found) => found,
        Err(key_error) => {
            let default_section = attr(interp, this, "default_section")?;
            if not_equals(interp, section, &default_section)? {
                return Err(no_section_from_none(
                    interp,
                    &generation,
                    section,
                    key_error,
                ));
            }
            new_dict()
        }
    };
    let vardict = new_dict();
    if truthy(interp, vars)? {
        let mut entries = Items::of(interp, vars)?;
        while let Some((key, value)) = entries.next(interp)? {
            let value = if value.is_none() {
                value
            } else {
                to_str(interp, &value)?
            };
            let key = optionxform(interp, this, key)?;
            setitem(interp, &vardict, key, value)?;
        }
    }
    let defaults = attr(interp, this, "_defaults")?;
    let chain_map = generation.global("_ChainMap")?;
    if chain_map.is_identical_to(&generation.chain_map) {
        return Ok(Map::chain(vardict, sectiondict, defaults));
    }
    Ok(Map::Object(call(
        interp,
        chain_map,
        &[vardict, sectiondict, defaults],
    )?))
}

/// `RawConfigParser._unify_values(...)` called from Python.
pub(super) fn unify_values(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RCP_UNIFY, a)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    let vars = b.or_none(2);
    let map = unify_impl(interp, &this, &section, &vars)?;
    let generation = generation_for(&this)?;
    map.to_value(interp, &generation)
}

/// `RawConfigParser._convert_to_boolean(self, value)`.
pub(super) fn convert_to_boolean(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_TO_BOOL, a)?;
    let this = b.or_none(0);
    let value = b.or_none(1);
    let states = attr(interp, &this, "BOOLEAN_STATES")?;
    let key = lower(interp, &value)?;
    if !contains(interp, &states, &key)? {
        let msg = match value.as_str() {
            Some(s) => format!("Not a boolean: {s}"),
            None => {
                let msg = percent(interp, "Not a boolean: %s", value.clone())?;
                str_text(&msg).unwrap_or_default()
            }
        };
        return Err(value_error(msg));
    }
    let states = attr(interp, &this, "BOOLEAN_STATES")?;
    let key = lower(interp, &value)?;
    getitem(interp, &states, &key)
}

fn validate_impl(
    interp: &mut Interpreter,
    this: &Value,
    section: &Value,
    option: &Value,
    value: &Value,
) -> Result<()> {
    let _frame = frame(interp)?;
    if !is_str(section) {
        return Err(type_error("section names must be strings"));
    }
    if !is_str(option) {
        return Err(type_error("option keys must be strings"));
    }
    let allow_no_value = attr(interp, this, "_allow_no_value")?;
    if (!truthy(interp, &allow_no_value)? || truthy(interp, value)?) && !is_str(value) {
        return Err(type_error("option values must be strings"));
    }
    Ok(())
}

/// `RawConfigParser._validate_value_types(self, *, section="", option="",
/// value="")`.
pub(super) fn validate_value_types(
    interp: &mut Interpreter,
    a: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::RCP_VALIDATE, a)?;
    let this = b.or_none(0);
    let section = b.or(1, || Value::string(""));
    let option = b.or(2, || Value::string(""));
    let value = b.or(3, || Value::string(""));
    validate_impl(interp, &this, &section, &option, &value)?;
    Ok(Value::none())
}

/// `RawConfigParser.converters` (property getter): `self._converters`.
pub(super) fn converters(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::RCP_CONVERTERS, a)?;
    let this = b.or_none(0);
    attr(interp, &this, "_converters")
}

/// `isinstance(val, list)` for the values `_join_multiline_values` joins.
pub(super) fn is_list(
    interp: &mut Interpreter,
    generation: &Generation,
    value: &Value,
) -> Result<bool> {
    match value.kind() {
        ValueKind::List(_) => return Ok(true),
        ValueKind::Str(_) | ValueKind::None | ValueKind::Int(_) | ValueKind::Bool(_) => {
            return Ok(false);
        }
        _ => {}
    }
    if value.as_py_instance_rc().is_none() {
        return Ok(false);
    }
    isinstance(interp, value, &generation.list_type)
}

/// `self._handle_error(e, fpname, lineno, line)`.
pub(super) fn call_handle_error(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
    fpname: &Value,
    lineno: &Value,
    line: &Value,
) -> Result<Value> {
    match resolve(interp, this, "_handle_error")? {
        Resolved::Native(Id::HandleError) => {
            handle_error_impl(interp, this, exc, fpname, lineno, line)
        }
        other => {
            let callee = callable(interp, this, "_handle_error", other)?;
            call(
                interp,
                callee,
                &[exc, fpname.clone(), lineno.clone(), line.clone()],
            )
        }
    }
}

/// `append` re-exported for `read.rs` (the `cursect[optname].append(...)`
/// calls).
pub(super) fn list_append(interp: &mut Interpreter, list: &Value, item: Value) -> Result<()> {
    append(interp, list, item)
}
