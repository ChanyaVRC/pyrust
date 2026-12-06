//! `__doc__` of the native builtins and builtin types, issue #3887.
//!
//! CPython's C-level builtin functions (`len`, `abs`, `open`, ...), builtin
//! types (`int`, `str`, `range`, `type`, ...), C-level `types` types
//! (`code`, `function`, `method`, `GenericAlias`, `UnionType`, ...), and their
//! methods, slot wrappers, classmethods, staticmethods, and field descriptors
//! carry CPython 3.12.3 docstrings.  The strings in [`table`] were extracted
//! deterministically from CPython 3.12.3 by `tools/gen_builtin_docs.py`.
//!
//! Lookups are strictly cold-path (binary search over sorted static slices)
//! with zero runtime overhead on hot paths.

mod table;

/// `builtins.__doc__`.
pub const BUILTINS_MODULE_DOC: &str = table::BUILTINS_MODULE_DOC;

/// `__doc__` of the method-wrapper `__call__` every C callable exposes
/// (`len.__call__`, `[].append.__call__`, `int.__call__`).
pub const CALL_WRAPPER: &str = table::CALL_WRAPPER;

/// One C-level builtin or `types` type: its own `__doc__`, its `__mro__`
/// after itself (by name), and the `__doc__` of each routine or field
/// descriptor in its own `__dict__`, sorted by name.
pub struct TypeEntry {
    pub name: &'static str,
    pub doc: Option<&'static str>,
    pub mro: &'static [&'static str],
    pub attrs: &'static [(&'static str, Option<&'static str>)],
}

fn find<'a, T>(rows: &'a [T], key: &str, name: impl Fn(&T) -> &str) -> Option<&'a T> {
    rows.binary_search_by(|row| name(row).cmp(key))
        .ok()
        .map(|index| &rows[index])
}

fn type_entry(name: &str) -> Option<&'static TypeEntry> {
    find(table::TYPES, name, |entry| entry.name)
}

/// `__doc__` of a C-level function in `builtins` (`"len"`, `"abs"`, `"open"`).
/// The outer `None` means the key is not a CPython `builtins` C function;
/// `Some(None)` means it is one without a docstring.
#[cold]
pub fn function(key: &str) -> Option<Option<&'static str>> {
    find(table::FUNCTIONS, key, |row| row.0).map(|row| row.1)
}

/// `type.__doc__` of the builtin or `types` C type named `name` (`"int"`,
/// `"range"`, `"type"`, `"code"`), or `None` when `name` is not in the table.
/// `Some(None)` means the type is known and has `__doc__ is None` in CPython
/// (`"ExceptionGroup"`, `"NoneType"`, `"generator"`, ...).
#[cold]
pub fn type_doc(name: &str) -> Option<Option<&'static str>> {
    type_entry(name).map(|entry| entry.doc)
}

/// `__doc__` of the attribute `owner.attr` (`str.split`, `int.__add__`,
/// `dict.fromkeys`, `int.real`), resolved through CPython's `__mro__` of
/// `owner`.  The outer `None` means `owner` is not in the table.
#[cold]
pub fn method(owner: &str, attr: &str) -> Option<Option<&'static str>> {
    type_entry(owner)?;
    let found = defining_type(owner, attr)
        .and_then(type_entry)
        .and_then(|base| find(base.attrs, attr, |row| row.0))
        .and_then(|row| row.1);
    Some(found)
}

/// The builtin/C type whose own `__dict__` defines `attr`, searched through
/// CPython's `__mro__` of `owner` (`"int"` for `bool.__add__`, `"object"` for
/// `range.__init__`); `None` when nothing in that MRO defines it or `owner`
/// is not in the table.
#[cold]
pub fn defining_type(owner: &str, attr: &str) -> Option<&'static str> {
    let entry = type_entry(owner)?;
    std::iter::once(entry.name)
        .chain(entry.mro.iter().copied())
        .filter_map(type_entry)
        .find(|base| find(base.attrs, attr, |row| row.0).is_some())
        .map(|base| base.name)
}

/// `__doc__` of the builtin registered as `key`: a `builtins` function
/// (`"len"`), a builtin type (`"range"`), or a type's routine/descriptor
/// (`"str.split"`, `"types.GenericAlias.__getitem__"`).  `None` when `key`
/// does not name a known builtin or `types` C type entry.
#[cold]
pub fn for_key(key: &str) -> Option<Option<&'static str>> {
    if let Some(found) = function(key) {
        return Some(found);
    }
    match key.rsplit_once('.') {
        Some((owner, name)) => {
            let owner = owner
                .strip_prefix("types.")
                .or_else(|| owner.strip_prefix("builtins."))
                .unwrap_or(owner);
            self::method(owner, name)
        }
        None => type_doc(key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted<T>(rows: &[T], name: impl Fn(&T) -> &str) -> bool {
        rows.windows(2).all(|pair| name(&pair[0]) < name(&pair[1]))
    }

    #[test]
    fn tables_are_sorted_for_binary_search() {
        assert!(sorted(table::FUNCTIONS, |row| row.0));
        assert!(sorted(table::TYPES, |entry| entry.name));
        for entry in table::TYPES {
            assert!(sorted(entry.attrs, |row| row.0), "{}", entry.name);
        }
    }

    #[test]
    fn builtin_functions_match_cpython() {
        assert_eq!(
            function("len"),
            Some(Some("Return the number of items in a container."))
        );
        assert_eq!(
            function("abs"),
            Some(Some("Return the absolute value of the argument."))
        );
        assert!(function("open").flatten().is_some());
        assert!(function("__import__").flatten().is_some());
        assert_eq!(function("help"), None);
        assert_eq!(function("math.sin"), None);
    }

    #[test]
    fn types_and_methods_resolve_through_the_mro() {
        assert!(
            type_doc("int")
                .flatten()
                .is_some_and(|d| d.starts_with("int([x]) -> integer"))
        );
        assert!(
            type_doc("type")
                .flatten()
                .is_some_and(|d| d.starts_with("type(object) -> the object's type"))
        );
        assert!(
            type_doc("range")
                .flatten()
                .is_some_and(|d| d.starts_with("range(stop) -> range object"))
        );
        assert_eq!(type_doc("ExceptionGroup"), Some(None));
        assert_eq!(type_doc("Counter"), None);

        assert!(
            method("str", "split")
                .flatten()
                .is_some_and(|d| d.starts_with("Return a list of the substrings in the string"))
        );
        assert_eq!(method("bool", "__add__"), Some(Some("Return self+value.")));
        assert_eq!(
            method("ValueError", "__str__"),
            Some(Some("Return str(self)."))
        );
        assert_eq!(
            method("int", "real"),
            Some(Some("the real part of a complex number"))
        );
        assert!(
            method("dict", "fromkeys")
                .flatten()
                .is_some_and(|d| d.starts_with("Create a new dictionary with keys"))
        );
        assert_eq!(method("Counter", "update"), None);
        assert_eq!(defining_type("bool", "__add__"), Some("int"));
        assert_eq!(defining_type("range", "__new__"), Some("range"));
        assert_eq!(defining_type("range", "__init__"), Some("object"));
        assert_eq!(defining_type("range", "append"), None);
    }

    #[test]
    fn registry_keys_cover_functions_types_and_methods() {
        assert_eq!(for_key("len"), function("len"));
        assert_eq!(
            for_key("list.append"),
            Some(Some("Append object to the end of the list."))
        );
        assert_eq!(
            for_key("types.GenericAlias.__getitem__"),
            Some(Some("Return self[key]."))
        );
        assert_eq!(
            for_key("types.UnionType.__or__"),
            Some(Some("Return self|value."))
        );
        assert_eq!(for_key("os.path.join"), None);
    }
}
