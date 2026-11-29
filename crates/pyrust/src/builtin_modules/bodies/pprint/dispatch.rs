//! `self.<method>` resolution for the native `PrettyPrinter` methods.
//!
//! `Lib/pprint.py` reaches every step through `self` (`self._format`,
//! `self._repr`, `self.format`, `self._safe_repr`, `self._format_items`, ...)
//! and through the `_dispatch` table, so a subclass overriding any of them
//! changes everything built on top.  [`resolve`] performs that attribute
//! lookup and reports when it still finds this module's own native method,
//! which the callers then run directly instead of making a Python-level call;
//! [`handler_id`] does the same for a function found in `_dispatch`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

/// A native `PrettyPrinter` method.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum NativeId {
    Pprint,
    Pformat,
    Isrecursive,
    Isreadable,
    Format,
    PprintDataclass,
    PprintDict,
    PprintOrderedDict,
    PprintList,
    PprintTuple,
    PprintSet,
    PprintStr,
    PprintBytes,
    PprintBytearray,
    PprintMappingproxy,
    PprintSimplenamespace,
    FormatDictItems,
    FormatNamespaceItems,
    FormatItems,
    Repr,
    FormatMethod,
    PprintDefaultDict,
    PprintCounter,
    PprintChainMap,
    PprintDeque,
    PprintUserDict,
    PprintUserList,
    PprintUserString,
    SafeRepr,
}

/// Every native method with its attribute name, in `PrettyPrinter.__dict__`
/// order.
pub(super) const METHODS: [(&str, NativeId); 29] = [
    ("pprint", NativeId::Pprint),
    ("pformat", NativeId::Pformat),
    ("isrecursive", NativeId::Isrecursive),
    ("isreadable", NativeId::Isreadable),
    ("_format", NativeId::Format),
    ("_pprint_dataclass", NativeId::PprintDataclass),
    ("_pprint_dict", NativeId::PprintDict),
    ("_pprint_ordered_dict", NativeId::PprintOrderedDict),
    ("_pprint_list", NativeId::PprintList),
    ("_pprint_tuple", NativeId::PprintTuple),
    ("_pprint_set", NativeId::PprintSet),
    ("_pprint_str", NativeId::PprintStr),
    ("_pprint_bytes", NativeId::PprintBytes),
    ("_pprint_bytearray", NativeId::PprintBytearray),
    ("_pprint_mappingproxy", NativeId::PprintMappingproxy),
    ("_pprint_simplenamespace", NativeId::PprintSimplenamespace),
    ("_format_dict_items", NativeId::FormatDictItems),
    ("_format_namespace_items", NativeId::FormatNamespaceItems),
    ("_format_items", NativeId::FormatItems),
    ("_repr", NativeId::Repr),
    ("format", NativeId::FormatMethod),
    ("_pprint_default_dict", NativeId::PprintDefaultDict),
    ("_pprint_counter", NativeId::PprintCounter),
    ("_pprint_chain_map", NativeId::PprintChainMap),
    ("_pprint_deque", NativeId::PprintDeque),
    ("_pprint_user_dict", NativeId::PprintUserDict),
    ("_pprint_user_list", NativeId::PprintUserList),
    ("_pprint_user_string", NativeId::PprintUserString),
    ("_safe_repr", NativeId::SafeRepr),
];

impl NativeId {
    /// The attribute name of this method.
    pub(super) fn name(self) -> &'static str {
        METHODS[self as usize].0
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: deciding whether `self._format` (etc.) is still the native method
//     needs the function objects stored in `PrettyPrinter.__dict__`.
// (b) One entry (indexed by `NativeId`) per module generation: a re-import
//     after `del sys.modules["pprint"]` creates a new class, and instances of
//     the old one keep working.  The entries are this module's own builtin
//     functions, so they pin no user data.
pyrust_core::gil_local! {
    static NATIVE: RefCell<Vec<Vec<Value>>> = const { RefCell::new(Vec::new()) };
}

/// Record the function objects of one `PrettyPrinter` generation, indexed by
/// `NativeId` (`Value::none()` for a missing entry).
pub(super) fn register(generation: Vec<Value>) {
    NATIVE.with(|native| native.borrow_mut().push(generation));
}

fn is_native(raw: &Value, id: NativeId) -> bool {
    NATIVE.with(|native| {
        native
            .borrow()
            .iter()
            .any(|generation| generation[id as usize].is_identical_to(raw))
    })
}

/// The native method `raw` is, if any (a function found in `_dispatch`).
pub(super) fn handler_id(raw: &Value) -> Option<NativeId> {
    NATIVE.with(|native| {
        native.borrow().iter().find_map(|generation| {
            generation
                .iter()
                .position(|value| value.is_identical_to(raw))
                .map(|index| METHODS[index].1)
        })
    })
}

// Per-interpreter state (`gil_local!`):
// (a) Why: `_safe_repr` compares `type(object).__repr__` with `int.__repr__`,
//     `dict.__repr__`, `list.__repr__` and `tuple.__repr__` for every object
//     that is not an exact builtin; fetching the four slot wrappers once saves
//     four attribute lookups per object.
// (b) The slot wrappers of the builtin types never change, so the first
//     import fills the cache for the life of the interpreter; they pin no
//     user data.
pyrust_core::gil_local! {
    static BUILTIN_REPRS: RefCell<Option<[Value; 4]>> = const { RefCell::new(None) };
}

/// `[int.__repr__, dict.__repr__, list.__repr__, tuple.__repr__]`.
pub(super) fn builtin_reprs(interp: &mut Interpreter) -> Result<[Value; 4]> {
    if let Some(cached) = BUILTIN_REPRS.with(|cache| cache.borrow().clone()) {
        return Ok(cached);
    }
    let mut reprs: [Value; 4] = std::array::from_fn(|_| Value::none());
    for (slot, name) in reprs.iter_mut().zip(["int", "dict", "list", "tuple"]) {
        let class = super::support::builtin(interp, name)?;
        *slot = interp.get_attr(&class, "__repr__")?;
    }
    BUILTIN_REPRS.with(|cache| *cache.borrow_mut() = Some(reprs.clone()));
    Ok(reprs)
}

/// `self.<name of id>`: `None` when the instance dictionary does not shadow
/// the name and the class attribute the MRO finds is the native `id` method
/// (the caller runs it natively), otherwise the bound attribute to call.
pub(super) fn resolve(
    interp: &mut Interpreter,
    this: &Value,
    id: NativeId,
) -> Result<Option<Value>> {
    let name = id.name();
    if let Some(instance) = this.as_py_instance_rc() {
        let class = {
            let instance = instance.borrow();
            (!instance.attrs.contains_key(name)).then(|| Rc::clone(&instance.class))
        };
        if let Some(raw) =
            class.and_then(|class| crate::interpreter::lookup_class_attr(&class, name))
            && is_native(&raw, id)
        {
            return Ok(None);
        }
    }
    Ok(Some(interp.get_attr(this, name)?))
}

#[cfg(test)]
mod tests {
    use super::{METHODS, NativeId};

    #[test]
    fn methods_table_is_indexed_by_native_id() {
        for (index, (name, id)) in METHODS.iter().enumerate() {
            assert_eq!(*id as usize, index, "{name}");
            assert_eq!(id.name(), *name);
        }
        assert_eq!(NativeId::SafeRepr as usize, METHODS.len() - 1);
    }
}
