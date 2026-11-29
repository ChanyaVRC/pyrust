//! CPython 3.12.3's docstrings of `Modules/_localemodule.c`.

pub(super) const MODULE_DOC: &str = "Support for POSIX locales.";

const SETLOCALE_DOC: &str = "Activates/queries locale processing.";

const LOCALECONV_DOC: &str = "Returns numeric and monetary locale-specific parameters.";

const STRCOLL_DOC: &str = "Compares two strings according to the locale.";

const STRXFRM_DOC: &str = "Return a string that can be used as a key for locale-aware comparisons.";

const GETENCODING_DOC: &str = "Get the current locale encoding.";

/// The docstring of a native `_locale` callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    Some(match registry_key.strip_prefix("_locale.")? {
        "setlocale" => Some(SETLOCALE_DOC),
        "localeconv" => Some(LOCALECONV_DOC),
        "strcoll" => Some(STRCOLL_DOC),
        "strxfrm" => Some(STRXFRM_DOC),
        "getencoding" => Some(GETENCODING_DOC),
        _ => None,
    })
}
