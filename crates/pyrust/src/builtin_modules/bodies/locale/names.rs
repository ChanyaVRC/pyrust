//! The locale name aliasing engine of `Lib/locale.py` (`_replace_encoding`,
//! `_append_modifier`, `normalize`, `_parse_localename`,
//! `_build_localename`) and the functions built on it (`getdefaultlocale`,
//! `_getdefaultlocale`, `getlocale`, `setlocale`, `resetlocale`,
//! `getpreferredencoding`).
//!
//! `normalize` runs over [`Tables`]: the live module globals
//! (`locale_alias`, `locale_encoding_alias`, `_replace_encoding`,
//! `_append_modifier`) for the Python-level function, or the static CPython
//! tables for the emulated C library.  `encodings.normalize_encoding` and
//! `encodings.aliases.aliases` are pyrust's native ones, so neither
//! `encodings` nor its codec registry is imported.

use crate::builtin_modules::_locale;
use crate::builtin_modules::encodings::normalize_encoding_str;
use crate::builtin_modules::encodings_aliases::ALIASES;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::Value;

use super::support::{
    bind_args, call, call_global, contains_str, dict_get, getitem, global, method, raise_from_none,
    sig, str_of, str_text, truthy, try_except_locale_error, try_except_type_or_value, type_error,
    unpack2, warn,
};
use super::tables::{LOCALE_ALIAS, LOCALE_ENCODING_ALIAS};

const REPLACE_ENCODING: crate::builtin_modules::json::args::Sig =
    sig("_replace_encoding", &["code", "encoding"], 0);
const APPEND_MODIFIER: crate::builtin_modules::json::args::Sig =
    sig("_append_modifier", &["code", "modifier"], 0);
const NORMALIZE: crate::builtin_modules::json::args::Sig = sig("normalize", &["localename"], 0);
const PARSE_LOCALENAME: crate::builtin_modules::json::args::Sig =
    sig("_parse_localename", &["localename"], 0);
const BUILD_LOCALENAME: crate::builtin_modules::json::args::Sig =
    sig("_build_localename", &["localetuple"], 0);
const GETDEFAULTLOCALE: crate::builtin_modules::json::args::Sig =
    sig("getdefaultlocale", &["envvars"], 1);
const GETDEFAULTLOCALE_IMPL: crate::builtin_modules::json::args::Sig =
    sig("_getdefaultlocale", &["envvars"], 1);
const GETLOCALE: crate::builtin_modules::json::args::Sig = sig("getlocale", &["category"], 1);
const SETLOCALE: crate::builtin_modules::json::args::Sig =
    sig("setlocale", &["category", "locale"], 1);
const RESETLOCALE: crate::builtin_modules::json::args::Sig = sig("resetlocale", &["category"], 1);
const GETPREFERREDENCODING: crate::builtin_modules::json::args::Sig =
    sig("getpreferredencoding", &["do_setlocale"], 1);

const BUILD_ERROR: &str =
    "Locale must be None, a string, or an iterable of two strings -- language code, encoding.";

/// `('LC_ALL', 'LC_CTYPE', 'LANG', 'LANGUAGE')`.
fn default_envvars() -> Value {
    Value::tuple(
        ["LC_ALL", "LC_CTYPE", "LANG", "LANGUAGE"]
            .into_iter()
            .map(Value::string)
            .collect(),
    )
}

/// Python's `str.lower()`.
fn py_lower(s: &str) -> String {
    if s.is_ascii() {
        s.to_ascii_lowercase()
    } else {
        pyrust_builtins::string::unicode_lower(s)
    }
}

/// A `str` result of a module global the source treats as text.
fn expect_text(value: &Value) -> Result<String> {
    str_text(value).ok_or_else(|| {
        type_error(format!(
            "expected str instance, {} found",
            value_type_name_str(value)
        ))
    })
}

// ---------------------------------------------------------------------------
// The aliasing engine
// ---------------------------------------------------------------------------

/// What `normalize` reads and calls.
pub(crate) trait Tables {
    /// `locale_alias.get(name, None)`.
    fn alias(&mut self, name: &str) -> Result<Option<String>>;
    /// `_replace_encoding(code, encoding)`.
    fn replace_encoding(&mut self, code: &str, encoding: &str) -> Result<String>;
    /// `_append_modifier(code, modifier)`.
    fn append_modifier(&mut self, code: &str, modifier: &str) -> Result<String>;
}

/// `_replace_encoding(code, encoding)` with `encoding_alias` for
/// `locale_encoding_alias.get`.
fn replace_encoding_with(
    code: &str,
    encoding: &str,
    encoding_alias: &mut dyn FnMut(&str) -> Result<Option<String>>,
) -> Result<String> {
    let langname = code.find('.').map_or(code, |dot| &code[..dot]);
    // Convert the encoding to a C lib compatible encoding string
    let norm_encoding = normalize_encoding_str(encoding);
    let lowered = py_lower(&norm_encoding);
    let norm_encoding = ALIASES
        .iter()
        .find(|(alias, _)| *alias == lowered)
        .map_or(norm_encoding, |(_, codec)| (*codec).to_string());
    let mut encoding = norm_encoding.clone();
    let norm_encoding = py_lower(&norm_encoding);
    if let Some(found) = encoding_alias(&norm_encoding)? {
        encoding = found;
    } else {
        let norm_encoding = norm_encoding.replace(['_', '-'], "");
        if let Some(found) = encoding_alias(&norm_encoding)? {
            encoding = found;
        }
    }
    Ok(format!("{langname}.{encoding}"))
}

/// `_append_modifier(code, modifier)`.
fn append_modifier_with<T: Tables + ?Sized>(
    tables: &mut T,
    code: &str,
    modifier: &str,
) -> Result<String> {
    if modifier == "euro" {
        let Some((_, encoding)) = code.split_once('.') else {
            return Ok(format!("{code}.ISO8859-15"));
        };
        if encoding == "ISO8859-15" || encoding == "UTF-8" {
            return Ok(code.to_string());
        }
        if encoding == "ISO8859-1" {
            return tables.replace_encoding(code, "ISO8859-15");
        }
    }
    Ok(format!("{code}@{modifier}"))
}

/// `normalize(localename)` for a lowered name: `None` when normalization
/// fails and the original name is returned.
fn normalize_with<T: Tables + ?Sized>(tables: &mut T, lowered: &str) -> Result<Option<String>> {
    // Normalize the locale name and extract the encoding and modifier
    let code = lowered.replace(':', ".");
    let (code, modifier) = code.split_once('@').unwrap_or((&code, ""));
    let (langname, encoding) = match code.split_once('.') {
        Some((langname, rest)) => (langname, rest.split('.').next().unwrap_or_default()),
        None => (code, ""),
    };

    // First lookup: fullname (possibly with encoding and modifier)
    let mut lang_enc = langname.to_string();
    if !encoding.is_empty() {
        let norm_encoding = encoding.replace(['-', '_'], "");
        lang_enc.push('.');
        lang_enc.push_str(&norm_encoding);
    }
    let mut lookup_name = lang_enc.clone();
    if !modifier.is_empty() {
        lookup_name.push('@');
        lookup_name.push_str(modifier);
    }
    if let Some(code) = tables.alias(&lookup_name)? {
        return Ok(Some(code));
    }

    if !modifier.is_empty() {
        // Second try: fullname without modifier (possibly with encoding)
        if let Some(code) = tables.alias(&lang_enc)? {
            match code.split_once('@') {
                None => return tables.append_modifier(&code, modifier).map(Some),
                Some((_, defmod)) if py_lower(defmod) == modifier => return Ok(Some(code)),
                Some(_) => {}
            }
        }
    }

    if !encoding.is_empty() {
        // Third try: langname (without encoding, possibly with modifier)
        let mut lookup_name = langname.to_string();
        if !modifier.is_empty() {
            lookup_name.push('@');
            lookup_name.push_str(modifier);
        }
        if let Some(code) = tables.alias(&lookup_name)? {
            return match code.split_once('@') {
                None => tables.replace_encoding(&code, encoding).map(Some),
                Some((code, modifier)) => {
                    let replaced = tables.replace_encoding(code, encoding)?;
                    Ok(Some(format!("{replaced}@{modifier}")))
                }
            };
        }

        if !modifier.is_empty() {
            // Fourth try: langname (without encoding and modifier)
            if let Some(code) = tables.alias(langname)? {
                match code.split_once('@') {
                    None => {
                        let code = tables.replace_encoding(&code, encoding)?;
                        return tables.append_modifier(&code, modifier).map(Some);
                    }
                    Some((code, defmod)) if py_lower(defmod) == modifier => {
                        let replaced = tables.replace_encoding(code, encoding)?;
                        return Ok(Some(format!("{replaced}@{defmod}")));
                    }
                    Some(_) => {}
                }
            }
        }
    }
    Ok(None)
}

/// CPython's tables, as the emulated C library knows them.
struct StaticTables;

fn static_encoding_alias(name: &str) -> Result<Option<String>> {
    Ok(LOCALE_ENCODING_ALIAS
        .iter()
        .find(|(alias, _)| *alias == name)
        .map(|(_, encoding)| (*encoding).to_string()))
}

impl Tables for StaticTables {
    fn alias(&mut self, name: &str) -> Result<Option<String>> {
        Ok(LOCALE_ALIAS
            .iter()
            .find(|(alias, _)| *alias == name)
            .map(|(_, code)| (*code).to_string()))
    }

    fn replace_encoding(&mut self, code: &str, encoding: &str) -> Result<String> {
        replace_encoding_with(code, encoding, &mut static_encoding_alias)
    }

    fn append_modifier(&mut self, code: &str, modifier: &str) -> Result<String> {
        append_modifier_with(self, code, modifier)
    }
}

/// `normalize(name)` over CPython's static tables.
pub(crate) fn normalize_static(name: &str) -> String {
    normalize_with(&mut StaticTables, &py_lower(name))
        .ok()
        .flatten()
        .unwrap_or_else(|| name.to_string())
}

/// The live module globals.
struct LiveTables<'i> {
    interp: &'i mut Interpreter,
}

/// `locale_encoding_alias.get(name)` over the live global (`in` + `[]`).
fn live_encoding_alias(interp: &mut Interpreter, name: &str) -> Result<Option<String>> {
    let table = global("locale_encoding_alias")?;
    if !contains_str(interp, &table, name)? {
        return Ok(None);
    }
    let found = getitem(interp, &table, name)?;
    expect_text(&found).map(Some)
}

impl Tables for LiveTables<'_> {
    fn alias(&mut self, name: &str) -> Result<Option<String>> {
        let table = global("locale_alias")?;
        let found = dict_get(self.interp, &table, name)?;
        if found.is_none() {
            return Ok(None);
        }
        expect_text(&found).map(Some)
    }

    fn replace_encoding(&mut self, code: &str, encoding: &str) -> Result<String> {
        let result = call_global(
            self.interp,
            "_replace_encoding",
            "locale._replace_encoding",
            &[Value::string(code), Value::string(encoding)],
            &[],
            |interp| replace_encoding_live(interp, code, encoding).map(Value::string),
        )?;
        expect_text(&result)
    }

    fn append_modifier(&mut self, code: &str, modifier: &str) -> Result<String> {
        let result = call_global(
            self.interp,
            "_append_modifier",
            "locale._append_modifier",
            &[Value::string(code), Value::string(modifier)],
            &[],
            |interp| {
                append_modifier_with(&mut LiveTables { interp }, code, modifier).map(Value::string)
            },
        )?;
        expect_text(&result)
    }
}

fn replace_encoding_live(interp: &mut Interpreter, code: &str, encoding: &str) -> Result<String> {
    replace_encoding_with(code, encoding, &mut |name| {
        live_encoding_alias(interp, name)
    })
}

/// The text the source treats `value` as for `'.' in value`, failing as
/// that test does for a non-`str`.
fn contains_text(interp: &mut Interpreter, value: &Value, item: &str) -> Result<String> {
    super::support::text_or(interp, value, |interp, v| {
        super::support::probe_contains(interp, v, item)
    })
}

/// `_replace_encoding(code, encoding)`.
pub(super) fn replace_encoding(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&REPLACE_ENCODING, args)?;
    let code = b.take_or_none(0);
    let encoding = b.take_or_none(1);
    let code = contains_text(interp, &code, ".")?;
    let encoding = expect_text(&encoding)?;
    replace_encoding_live(interp, &code, &encoding).map(Value::string)
}

/// `_append_modifier(code, modifier)`.
pub(super) fn append_modifier(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&APPEND_MODIFIER, args)?;
    let code = b.take_or_none(0);
    let modifier = b.take_or_none(1);
    let modifier = expect_text(&modifier)?;
    let code = contains_text(interp, &code, ".")?;
    append_modifier_with(&mut LiveTables { interp }, &code, &modifier).map(Value::string)
}

/// `normalize(localename)` of the live module.
pub(super) fn normalize_value(interp: &mut Interpreter, localename: &Value) -> Result<Value> {
    let lowered = match str_text(localename) {
        Some(text) => py_lower(&text),
        None => {
            let lowered = method(interp, localename, "lower", &[])?;
            expect_text(&lowered)?
        }
    };
    match normalize_with(&mut LiveTables { interp }, &lowered)? {
        Some(code) => Ok(Value::string(code)),
        None => Ok(localename.clone()),
    }
}

/// `normalize(localename)`.
pub(super) fn normalize(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let localename = bind_args(&NORMALIZE, args)?.take_or_none(0);
    normalize_value(interp, &localename)
}

/// `normalize(x)` through the module global.
fn call_normalize(interp: &mut Interpreter, localename: &Value) -> Result<Value> {
    call_global(
        interp,
        "normalize",
        "locale.normalize",
        std::slice::from_ref(localename),
        &[],
        |interp| normalize_value(interp, localename),
    )
}

/// `_parse_localename(localename)` of the live module.
pub(super) fn parse_localename_value(
    interp: &mut Interpreter,
    localename: &Value,
) -> Result<Value> {
    let code = call_normalize(interp, localename)?;
    let code = contains_text(interp, &code, "@")?;
    let mut code = code.as_str();
    if let Some((base, modifier)) = code.split_once('@') {
        // Deal with locale modifiers
        code = base;
        if modifier == "euro" && !code.contains('.') {
            // Assume Latin-9 for @euro locales.
            return Ok(Value::tuple(vec![
                Value::string(code),
                Value::string("iso-8859-15"),
            ]));
        }
    }
    if let Some((language, rest)) = code.split_once('.') {
        let encoding = rest.split('.').next().unwrap_or_default();
        return Ok(Value::tuple(vec![
            Value::string(language),
            Value::string(encoding),
        ]));
    }
    match code {
        "C" => Ok(Value::tuple(vec![Value::none(), Value::none()])),
        // On macOS "LC_CTYPE=UTF-8" is a valid locale setting
        "UTF-8" => Ok(Value::tuple(vec![Value::none(), Value::string("UTF-8")])),
        _ => {
            let shown = str_of(interp, localename)?;
            Err(PyError::named(
                "ValueError",
                format!("unknown locale: {shown}"),
            ))
        }
    }
}

/// `_parse_localename(localename)`.
pub(super) fn parse_localename(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let localename = bind_args(&PARSE_LOCALENAME, args)?.take_or_none(0);
    parse_localename_value(interp, &localename)
}

fn call_parse_localename(interp: &mut Interpreter, localename: &Value) -> Result<Value> {
    call_global(
        interp,
        "_parse_localename",
        "locale._parse_localename",
        std::slice::from_ref(localename),
        &[],
        |interp| parse_localename_value(interp, localename),
    )
}

/// `_build_localename(localetuple)` of the live module.
pub(super) fn build_localename_value(
    interp: &mut Interpreter,
    localetuple: &Value,
) -> Result<Value> {
    let built = try_except_type_or_value(interp, |interp| {
        let (language, encoding) = unpack2(interp, localetuple)?;
        let language = if language.is_none() {
            Value::string("C")
        } else {
            language
        };
        if encoding.is_none() {
            return Ok(language);
        }
        let dotted = super::support::add(interp, &language, &Value::string("."))?;
        super::support::add(interp, &dotted, &encoding)
    })?;
    match built {
        Ok(value) => Ok(value),
        Err(context) => Err(raise_from_none(interp, "TypeError", BUILD_ERROR, context)),
    }
}

/// `_build_localename(localetuple)`.
pub(super) fn build_localename(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let localetuple = bind_args(&BUILD_LOCALENAME, args)?.take_or_none(0);
    build_localename_value(interp, &localetuple)
}

fn call_build_localename(interp: &mut Interpreter, localetuple: &Value) -> Result<Value> {
    call_global(
        interp,
        "_build_localename",
        "locale._build_localename",
        std::slice::from_ref(localetuple),
        &[],
        |interp| build_localename_value(interp, localetuple),
    )
}

/// `getdefaultlocale(envvars=('LC_ALL', 'LC_CTYPE', 'LANG', 'LANGUAGE'))`.
pub(super) fn getdefaultlocale(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let envvars = bind_args(&GETDEFAULTLOCALE, args)?.take_or(0, default_envvars);
    // warnings._deprecated("locale.getdefaultlocale", ..., remove=(3, 15))
    warn(
        interp,
        "'locale.getdefaultlocale' is deprecated and slated for removal in Python 3.15. \
         Use setlocale(), getencoding() and getlocale() instead.",
        "DeprecationWarning",
        1,
    )?;
    call_getdefaultlocale_impl(interp, &envvars)
}

fn call_getdefaultlocale_impl(interp: &mut Interpreter, envvars: &Value) -> Result<Value> {
    call_global(
        interp,
        "_getdefaultlocale",
        "locale._getdefaultlocale",
        std::slice::from_ref(envvars),
        &[],
        |interp| getdefaultlocale_value(interp, envvars),
    )
}

/// `_getdefaultlocale(envvars)` of the live module.
fn getdefaultlocale_value(interp: &mut Interpreter, envvars: &Value) -> Result<Value> {
    // check if it's supported by the _locale module
    let c_module = interp.load_module("_locale")?;
    if let Some(getter) = super::support::getattr_opt(interp, &c_module, "_getdefaultlocale")? {
        let result = call(interp, getter, &[])?;
        let (code, encoding) = unpack2(interp, &result)?;
        let mut code = code;
        // make sure the code/encoding values are valid
        if cfg!(windows)
            && truthy(interp, &code)?
            && str_text(&code).is_some_and(|text| text.starts_with("0x"))
        {
            // map windows language identifier to language name
            let int_class = super::support::builtin(interp, "int")?;
            let ident = call(interp, int_class, &[code.clone(), Value::int(0)])?;
            let table = global("windows_locale")?;
            code = method(interp, &table, "get", &[ident])?;
        }
        return Ok(Value::tuple(vec![code, encoding]));
    }

    // fall back on POSIX behaviour
    let os = interp.load_module("os")?;
    let environ = interp.get_attr(&os, "environ")?;
    let lookup = interp.get_attr(&environ, "get")?;
    let mut iter = crate::interpreter::ConsumerIterator::new(interp, envvars)?;
    let mut localename = None;
    while let Some(variable) = iter.next(interp)? {
        let found = call(interp, lookup.clone(), &[variable.clone(), Value::none()])?;
        if truthy(interp, &found)? {
            let mut found = found;
            if variable.as_str() == Some("LANGUAGE") {
                let parts = method(interp, &found, "split", &[Value::string(":")])?;
                found =
                    crate::builtin_modules::operator::getitem_value(interp, parts, Value::int(0))?;
            }
            localename = Some(found);
            break;
        }
    }
    let localename = localename.unwrap_or_else(|| Value::string("C"));
    call_parse_localename(interp, &localename)
}

/// `_getdefaultlocale(envvars=('LC_ALL', 'LC_CTYPE', 'LANG', 'LANGUAGE'))`.
pub(super) fn getdefaultlocale_impl(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let envvars = bind_args(&GETDEFAULTLOCALE_IMPL, args)?.take_or(0, default_envvars);
    getdefaultlocale_value(interp, &envvars)
}

/// `_setlocale(category[, locale])` through the module global.
fn call_c_setlocale(
    interp: &mut Interpreter,
    category: &Value,
    locale: Option<&Value>,
) -> Result<Value> {
    let mut pos = vec![category.clone()];
    pos.extend(locale.cloned());
    let callee = global("_setlocale")?;
    let native = matches!(
        callee.kind(),
        crate::value::ValueKind::BuiltinFunction(key) if key == "_locale.setlocale"
    );
    let args: Vec<ExpandedCallArg> = pos
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    if native {
        return _locale::setlocale_call(interp, &args);
    }
    interp.call_function_expanded(callee, &args)
}

/// `getlocale(category=LC_CTYPE)`.
pub(super) fn getlocale(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let category = bind_args(&GETLOCALE, args)?.take_or(0, || Value::int(_locale::LC_CTYPE));
    let localename = call_c_setlocale(interp, &category, None)?;
    if super::support::equals_int(interp, &category, _locale::LC_ALL)?
        && contains_text(interp, &localename, ";")?.contains(';')
    {
        return Err(type_error("category LC_ALL is not supported"));
    }
    call_parse_localename(interp, &localename)
}

/// `setlocale(category, locale=None)` of the live module.
fn setlocale_value(interp: &mut Interpreter, category: &Value, locale: Value) -> Result<Value> {
    let mut locale = locale;
    if truthy(interp, &locale)? && str_text(&locale).is_none() {
        // convert to string
        let built = call_build_localename(interp, &locale)?;
        locale = call_normalize(interp, &built)?;
    }
    call_c_setlocale(interp, category, Some(&locale))
}

/// `setlocale(category, locale=None)`.
pub(super) fn setlocale(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&SETLOCALE, args)?;
    let category = b.take_or_none(0);
    let locale = b.take_or_none(1);
    setlocale_value(interp, &category, locale)
}

fn call_setlocale(
    interp: &mut Interpreter,
    category: &Value,
    locale: Option<Value>,
) -> Result<Value> {
    let pos = match &locale {
        Some(locale) => vec![category.clone(), locale.clone()],
        None => vec![category.clone()],
    };
    call_global(
        interp,
        "setlocale",
        "locale.setlocale",
        &pos,
        &[],
        |interp| setlocale_value(interp, category, locale.unwrap_or_else(Value::none)),
    )
}

/// `resetlocale(category=LC_ALL)`.
pub(super) fn resetlocale(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let category = bind_args(&RESETLOCALE, args)?.take_or(0, || Value::int(_locale::LC_ALL));
    warn(
        interp,
        "Use locale.setlocale(locale.LC_ALL, \"\") instead",
        "DeprecationWarning",
        1,
    )?;
    // `getdefaultlocale()` with its DeprecationWarning ignored.
    let loc = call_getdefaultlocale_impl(interp, &default_envvars())?;
    let built = call_build_localename(interp, &loc)?;
    call_c_setlocale(interp, &category, Some(&built))?;
    Ok(Value::none())
}

/// `getencoding()` through the module global.
fn call_getencoding(interp: &mut Interpreter) -> Result<Value> {
    call_global(
        interp,
        "getencoding",
        "_locale.getencoding",
        &[],
        &[],
        |_| Ok(Value::string(_locale::getencoding_str())),
    )
}

/// `getpreferredencoding(do_setlocale=True)`.
pub(super) fn getpreferredencoding(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let do_setlocale = bind_args(&GETPREFERREDENCODING, args)?.take_or(0, || Value::bool_(true));
    let sys = interp.load_module("sys")?;
    let flags = interp.get_attr(&sys, "flags")?;
    if let Some(warn_default) =
        super::support::getattr_opt(interp, &flags, "warn_default_encoding")?
        && truthy(interp, &warn_default)?
    {
        warn(
            interp,
            "UTF-8 Mode affects locale.getpreferredencoding(). Consider locale.getencoding() instead.",
            "EncodingWarning",
            1,
        )?;
    }
    let utf8_mode = interp.get_attr(&flags, "utf8_mode")?;
    if truthy(interp, &utf8_mode)? {
        return Ok(Value::string("utf-8"));
    }
    if cfg!(windows) {
        let _ = do_setlocale;
        return call_getencoding(interp);
    }
    if !truthy(interp, &do_setlocale)? {
        return call_getencoding(interp);
    }
    let ctype = Value::int(_locale::LC_CTYPE);
    let old_loc = call_setlocale(interp, &ctype, None)?;
    let result = try_except_locale_error(interp, |interp| {
        call_setlocale(interp, &ctype, Some(Value::string("")))
    })
    .and_then(|_| call_getencoding(interp));
    // finally: setlocale(LC_CTYPE, old_loc)
    call_setlocale(interp, &ctype, Some(old_loc))?;
    result
}
