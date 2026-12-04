//! `__text_signature__` of the native builtins, issue #3796.
//!
//! CPython's C-level callables (`builtin_function_or_method`,
//! `method_descriptor`, `wrapper_descriptor`, `method-wrapper`, ...) and C
//! types carry the Argument Clinic signature that `inspect.signature` parses:
//! `len.__text_signature__ == '($module, obj, /)'`,
//! `list.__text_signature__ == '(iterable=(), /)'`, and `None` where a
//! callable has none (`min`, `math.log`, `dict.update`).  The strings below
//! were extracted from CPython 3.12.3 by `tools/gen_text_signatures.py`, so
//! every lookup answers exactly what CPython does.
//!
//! The table is keyed by CPython's own names: a module function by
//! `"len"` / `"math.sin"`, a type by its `__name__`, and a method by its
//! owner type and name, resolved through the owner's CPython `__mro__`
//! (`True.__add__` is `int.__add__`).

mod table;

/// One C-level type: its own `__text_signature__`, its `__mro__` after
/// itself (by name), and the `__text_signature__` of each routine in its own
/// `__dict__`, sorted by name.
pub struct TypeEntry {
    pub name: &'static str,
    pub signature: Option<&'static str>,
    pub mro: &'static [&'static str],
    pub methods: &'static [(&'static str, Option<&'static str>)],
}

fn find<'a, T>(rows: &'a [T], key: &str, name: impl Fn(&T) -> &str) -> Option<&'a T> {
    rows.binary_search_by(|row| name(row).cmp(key))
        .ok()
        .map(|index| &rows[index])
}

fn type_entry(name: &str) -> Option<&'static TypeEntry> {
    find(table::TYPES, name, |entry| entry.name)
}

/// `__text_signature__` of a C-level module function, keyed `"len"` for
/// `builtins` and `"math.sin"` otherwise.  The outer `None` means the key is
/// not a CPython C function; `Some(None)` is a C function without a text
/// signature (`min`, `math.log`).
pub fn function(key: &str) -> Option<Option<&'static str>> {
    find(table::FUNCTIONS, key, |row| row.0).map(|row| row.1)
}

/// `type.__text_signature__` of the C type named `name` (`list` →
/// `(iterable=(), /)`, `range` → `None`), or `None` when `name` is not one of
/// CPython's C types.
pub fn type_signature(name: &str) -> Option<Option<&'static str>> {
    type_entry(name).map(|entry| entry.signature)
}

/// `__text_signature__` of the routine `owner.method` (`str.split`,
/// `int.__add__`, `dict.fromkeys`), found through CPython's `__mro__` of
/// `owner` like an attribute lookup.  A C type's routine CPython does not
/// define has no text signature (`Some(None)`); the outer `None` means
/// `owner` is not one of CPython's C types.
pub fn method(owner: &str, method: &str) -> Option<Option<&'static str>> {
    type_entry(owner)?;
    let found = defining_type(owner, method)
        .and_then(type_entry)
        .and_then(|base| find(base.methods, method, |row| row.0))
        .and_then(|row| row.1);
    Some(found)
}

/// The C type whose own `__dict__` defines `method`, searched through
/// CPython's `__mro__` of `owner` (`int` for `bool.__add__`, `object` for
/// `range.__init__`); `None` when nothing in that MRO defines it or `owner`
/// is not one of CPython's C types.
pub fn defining_type(owner: &str, method: &str) -> Option<&'static str> {
    let entry = type_entry(owner)?;
    std::iter::once(entry.name)
        .chain(entry.mro.iter().copied())
        .filter_map(type_entry)
        .find(|base| find(base.methods, method, |row| row.0).is_some())
        .map(|base| base.name)
}

/// `__text_signature__` of the builtin registered as `key`: a module
/// function (`"len"`, `"math.sin"`), a builtin type spelled as a callable
/// (`"property"`), or a type's routine (`"str.split"`).  `None` when `key`
/// names nothing CPython implements in C.
pub fn for_key(key: &str) -> Option<Option<&'static str>> {
    if let Some(found) = function(key) {
        return Some(found);
    }
    match key.rsplit_once('.') {
        Some((owner, name)) => self::method(owner, name),
        None => type_signature(key),
    }
}

/// `__text_signature__` of the method-wrapper `__call__` every C callable
/// exposes (`len.__call__`).
pub const CALL_WRAPPER: &str = "($self, /, *args, **kwargs)";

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
            assert!(sorted(entry.methods, |row| row.0), "{}", entry.name);
        }
    }

    #[test]
    fn module_functions_match_cpython() {
        assert_eq!(function("len"), Some(Some("($module, obj, /)")));
        assert_eq!(function("min"), Some(None));
        assert_eq!(function("math.sin"), Some(Some("($module, x, /)")));
        assert_eq!(function("math.log"), Some(None));
        assert_eq!(function("help"), None);
    }

    #[test]
    fn types_and_methods_resolve_through_the_mro() {
        assert_eq!(type_signature("list"), Some(Some("(iterable=(), /)")));
        assert_eq!(type_signature("range"), Some(None));
        assert_eq!(type_signature("Counter"), None);
        assert_eq!(
            method("str", "split"),
            Some(Some("($self, /, sep=None, maxsplit=-1)"))
        );
        assert_eq!(method("bool", "__add__"), Some(Some("($self, value, /)")));
        assert_eq!(method("ValueError", "__str__"), Some(Some("($self, /)")));
        assert_eq!(method("ValueError", "with_traceback"), Some(None));
        assert_eq!(method("dict", "update"), Some(None));
        assert_eq!(method("Counter", "update"), None);
        assert_eq!(defining_type("bool", "__add__"), Some("int"));
        assert_eq!(defining_type("range", "__new__"), Some("range"));
        assert_eq!(defining_type("range", "__init__"), Some("object"));
        assert_eq!(defining_type("range", "append"), None);
    }

    #[test]
    fn registry_keys_cover_functions_types_and_methods() {
        assert_eq!(for_key("sorted"), function("sorted"));
        assert_eq!(
            for_key("property"),
            Some(Some("(fget=None, fset=None, fdel=None, doc=None)"))
        );
        assert_eq!(for_key("list.append"), Some(Some("($self, object, /)")));
        assert_eq!(for_key("os.path.join"), None);
    }
}
