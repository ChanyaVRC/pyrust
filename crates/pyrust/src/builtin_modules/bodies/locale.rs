// `locale` module — 100% native Rust port of CPython 3.12.3's
// `Lib/locale.py` (issues #3226, #3539).
//
// The public surface is the source's: `from _locale import *` (the native
// `_locale` module: `setlocale`, `localeconv`, `strcoll`, `strxfrm`,
// `getencoding`, the `LC_*` constants, `CHAR_MAX`, `Error`), the number
// formatting APIs (`format_string`, `currency`, `str`, `localize`,
// `delocalize`, `atof`, `atoi`), the aliasing engine (`normalize` over
// `locale_alias` / `locale_encoding_alias`), `getlocale`, `setlocale`,
// `getdefaultlocale`, `resetlocale`, `getpreferredencoding` and
// `windows_locale`, plus the private helpers (`_override_localeconv`,
// `_localeconv`, `_setlocale`, `_grouping_intervals`, `_group`,
// `_strip_padding`, `_format`, `_localize`, `_replace_encoding`,
// `_append_modifier`, `_parse_localename`, `_build_localename`,
// `_getdefaultlocale`, `_strcoll`, `_strxfrm`), in the source's namespace
// order.  The functions read and call each other through the live module
// globals, as the source does.  No Python source is injected.
//
// Not bound: `encodings`, `re`, `_collections_abc` and `functools` (the
// native code needs none of them, and importing `encodings` / `re` would
// slow `import locale` down), `_percent_re` (matched natively), and the
// `_test` / `_print_locale` demo functions.
//
// The work is split under `bodies/locale/`:
// - `tables`: `locale_encoding_alias`, `locale_alias`, `windows_locale`;
// - `names`: the aliasing engine and the locale query/setting functions;
// - `format`: `localeconv` and the number formatting APIs;
// - `support` (interpreter plumbing, per-interpreter state), `docs`.
//
// Reference: <https://docs.python.org/3.12/library/locale.html>

#[path = "locale/docs.rs"]
mod docs;
#[path = "locale/format.rs"]
mod format;
#[path = "locale/names.rs"]
mod names;
#[path = "locale/support.rs"]
mod support;
#[path = "locale/tables.rs"]
mod tables;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

pub(crate) use self::names::normalize_static;

/// `locale.__all__` before the trailing `LC_MESSAGES`.
const ALL: [&str; 23] = [
    "getlocale",
    "getdefaultlocale",
    "getpreferredencoding",
    "Error",
    "setlocale",
    "resetlocale",
    "localeconv",
    "strcoll",
    "strxfrm",
    "str",
    "atof",
    "atoi",
    "format_string",
    "currency",
    "normalize",
    "LC_CTYPE",
    "LC_COLLATE",
    "LC_TIME",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_ALL",
    "CHAR_MAX",
    "getencoding",
];

/// The names `from _locale import *` binds, in `_locale`'s order.
const FROM_C_MODULE: &[&str] = &[
    "setlocale",
    "localeconv",
    "strcoll",
    "strxfrm",
    "getencoding",
    "LC_CTYPE",
    "LC_TIME",
    "LC_COLLATE",
    "LC_MONETARY",
    #[cfg(unix)]
    "LC_MESSAGES",
    "LC_NUMERIC",
    "LC_ALL",
    "CHAR_MAX",
    "Error",
];

/// The module namespace after the dunders, in CPython's order.
const NAMESPACE_ORDER: &[&str] = &[
    "__doc__",
    "sys",
    "_builtin_str",
    "__all__",
    "_strcoll",
    "_strxfrm",
    "setlocale",
    "localeconv",
    "strcoll",
    "strxfrm",
    "getencoding",
    "LC_CTYPE",
    "LC_TIME",
    "LC_COLLATE",
    "LC_MONETARY",
    "LC_MESSAGES",
    "LC_NUMERIC",
    "LC_ALL",
    "CHAR_MAX",
    "Error",
    "_localeconv",
    "_override_localeconv",
    "_grouping_intervals",
    "_group",
    "_strip_padding",
    "_format",
    "_localize",
    "format_string",
    "currency",
    "str",
    "delocalize",
    "localize",
    "atof",
    "atoi",
    "_setlocale",
    "_replace_encoding",
    "_append_modifier",
    "normalize",
    "_parse_localename",
    "_build_localename",
    "getdefaultlocale",
    "_getdefaultlocale",
    "getlocale",
    "resetlocale",
    "getpreferredencoding",
    "locale_encoding_alias",
    "locale_alias",
    "windows_locale",
];

/// The docstring of a native `locale` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn str_table(items: &[(&str, &str)]) -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    for (key, value) in items {
        dict.dict_insert(PyKey::str_from(key), Value::string(value))?;
    }
    Ok(dict)
}

fn int_table(items: &[(i64, &str)]) -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    for (key, value) in items {
        dict.dict_insert(PyKey::Int(*key), Value::string(value))?;
    }
    Ok(dict)
}

/// Bind what `Lib/locale.py` gets from its imports (`sys`, `str`,
/// `from _locale import *`) and module-level assignments (`__all__`,
/// `_localeconv`, `_override_localeconv`, `_setlocale`, the data tables),
/// put the namespace in CPython's order and record the module state.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let sys = interp.load_module("sys")?;
    let builtins = interp.load_module("builtins")?;
    let builtin_str = interp.get_attr(&builtins, "str")?;
    let c_module = interp.load_module("_locale")?;
    let ValueKind::PyModule(c_module) = c_module.kind() else {
        return Err(PyError::runtime("locale: _locale is not a module".into()));
    };
    let c_value = |name: &str| {
        c_module
            .borrow()
            .get_attr_value(name)
            .ok_or_else(|| PyError::runtime(format!("locale: missing _locale.{name}")))
    };
    // `from _locale import *`; the source re-binds `setlocale` and
    // `localeconv` (at the position the import gave them).
    let mut from_c = Vec::with_capacity(FROM_C_MODULE.len());
    for name in FROM_C_MODULE {
        if !matches!(*name, "setlocale" | "localeconv") {
            from_c.push((*name, c_value(name)?));
        }
    }
    let c_localeconv = c_value("localeconv")?;
    let c_setlocale = c_value("setlocale")?;

    let mut all: Vec<Value> = ALL.into_iter().map(Value::string).collect();
    if cfg!(unix) {
        all.push(Value::string("LC_MESSAGES"));
    }
    let encoding_alias = str_table(tables::LOCALE_ENCODING_ALIAS)?;
    let locale_alias = str_table(tables::LOCALE_ALIAS)?;
    let windows_locale = int_table(tables::WINDOWS_LOCALE)?;

    {
        let mut m = module.borrow_mut();
        m.insert_attr("sys".to_string(), sys);
        m.insert_attr("_builtin_str".to_string(), builtin_str);
        m.insert_attr("__all__".to_string(), Value::list(all));
        for (name, value) in from_c {
            m.insert_attr(name.to_string(), value);
        }
        m.insert_attr("_localeconv".to_string(), c_localeconv);
        m.insert_attr(
            "_override_localeconv".to_string(),
            Value::dict(PyDict::default()),
        );
        m.insert_attr("_setlocale".to_string(), c_setlocale);
        m.insert_attr("locale_encoding_alias".to_string(), encoding_alias);
        m.insert_attr("locale_alias".to_string(), locale_alias);
        m.insert_attr("windows_locale".to_string(), windows_locale);
    }
    {
        let mut m = module.borrow_mut();
        for name in NAMESPACE_ORDER {
            if let Some(value) = m.attrs.shift_remove(*name) {
                m.attrs.insert((*name).to_string(), value);
            }
        }
    }
    support::install_state(Rc::clone(module));
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
    }

    fn _strcoll(args) -> Result<Value> {
        format::strcoll(_interp, args)
    }

    fn _strxfrm(args) -> Result<Value> {
        format::strxfrm(_interp, args)
    }

    fn setlocale(args) -> Result<Value> {
        names::setlocale(_interp, args)
    }

    fn localeconv(args) -> Result<Value> {
        format::localeconv(_interp, args)
    }

    fn _grouping_intervals(args) -> Result<Value> {
        format::grouping_intervals(_interp, args)
    }

    fn _group(args) -> Result<Value> {
        format::group(_interp, args)
    }

    fn _strip_padding(args) -> Result<Value> {
        format::strip_padding(_interp, args)
    }

    fn _format(args) -> Result<Value> {
        format::format(_interp, args)
    }

    fn _localize(args) -> Result<Value> {
        format::localize_impl(_interp, args)
    }

    fn format_string(args) -> Result<Value> {
        format::format_string(_interp, args)
    }

    fn currency(args) -> Result<Value> {
        format::currency(_interp, args)
    }

    #[py_name = "str"]
    fn str_fn(args) -> Result<Value> {
        format::str_(_interp, args)
    }

    fn delocalize(args) -> Result<Value> {
        format::delocalize(_interp, args)
    }

    fn localize(args) -> Result<Value> {
        format::localize(_interp, args)
    }

    fn atof(args) -> Result<Value> {
        format::atof(_interp, args)
    }

    fn atoi(args) -> Result<Value> {
        format::atoi(_interp, args)
    }

    fn _replace_encoding(args) -> Result<Value> {
        names::replace_encoding(_interp, args)
    }

    fn _append_modifier(args) -> Result<Value> {
        names::append_modifier(_interp, args)
    }

    fn normalize(args) -> Result<Value> {
        names::normalize(_interp, args)
    }

    fn _parse_localename(args) -> Result<Value> {
        names::parse_localename(_interp, args)
    }

    fn _build_localename(args) -> Result<Value> {
        names::build_localename(_interp, args)
    }

    fn getdefaultlocale(args) -> Result<Value> {
        names::getdefaultlocale(_interp, args)
    }

    fn _getdefaultlocale(args) -> Result<Value> {
        names::getdefaultlocale_impl(_interp, args)
    }

    fn getlocale(args) -> Result<Value> {
        names::getlocale(_interp, args)
    }

    fn resetlocale(args) -> Result<Value> {
        names::resetlocale(_interp, args)
    }

    fn getpreferredencoding(args) -> Result<Value> {
        names::getpreferredencoding(_interp, args)
    }
}
