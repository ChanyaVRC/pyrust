//! CPython 3.12.3 docstrings of the `tomllib` callables and of
//! `TOMLDecodeError` (`Lib/tomllib/_parser.py`).  The package itself has no
//! docstring (`tomllib.__doc__ is None`).

pub(super) const TOMLDECODEERROR_DOC: &str = "An error raised if a document is not valid TOML.";

/// The docstring registered for a native callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    match registry_key {
        "tomllib.load" => Some(Some("Parse TOML from a binary file object.")),
        "tomllib.loads" => Some(Some("Parse TOML from a string.")),
        _ => None,
    }
}
