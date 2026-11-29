//! CPython 3.12.3's docstrings of `Lib/gettext.py`.

pub(super) const MODULE_DOC: &str = "Internationalization and localization support.

This module provides internationalization (I18N) and localization (L10N)
support for your Python programs by providing an interface to the GNU gettext
message catalog library.

I18N refers to the operation by which a program is made aware of multiple
languages.  L10N refers to the adaptation of your program, once
internationalized, to the local language and cultural habits.

";

const C2PY_DOC: &str = "Gets a C expression as used in PO files for plural forms and returns a
    Python function that implements an equivalent expression.
    ";

const GET_VERSIONS_DOC: &str = "Returns a tuple of major version, minor version";

const PARSE_DOC: &str = "Override this method to support alternative .mo formats.";

/// The docstring of a native `gettext` callable, by registry name: every
/// other function and method of the source has none.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    Some(match registry_key.strip_prefix("gettext.")? {
        "c2py" => Some(C2PY_DOC),
        "GNUTranslations._get_versions" => Some(GET_VERSIONS_DOC),
        "GNUTranslations._parse" => Some(PARSE_DOC),
        _ => None,
    })
}
