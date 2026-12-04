// Issue #3816: the `property` / `staticmethod` / `classmethod` / `super`
// types' own slot wrappers and methods, as bound to a receiver.
//
// The generic attribute layer asks typed questions keyed by
// `BuiltinTypeClass`; the registry names behind them live here, next to the
// presentation tables that decide `method-wrapper` vs `built-in method`.

/// Registry entry of `kind`'s own slot wrapper / method `name`.
fn descriptor_type_method_registry_name(
    kind: crate::interpreter::BuiltinTypeClass,
    name: &str,
) -> Option<&'static str> {
    use crate::interpreter::BuiltinTypeClass as K;
    Some(match (kind, name) {
        (K::Property, "__get__") => "property.__get__",
        (K::Property, "__set__") => "property.__set__",
        (K::Property, "__delete__") => "property.__delete__",
        (K::Property, "__init__") => "property.__init__",
        (K::Property, "__getattribute__") => "property.__getattribute__",
        (K::Property, "__set_name__") => "property.__set_name__",
        (K::Property, "getter") => "property.getter",
        (K::Property, "setter") => "property.setter",
        (K::Property, "deleter") => "property.deleter",
        (K::StaticMethod, "__get__") => "staticmethod.__get__",
        (K::StaticMethod, "__init__") => "staticmethod.__init__",
        (K::StaticMethod, "__repr__") => "staticmethod.__repr__",
        (K::StaticMethod, "__call__") => "staticmethod.__call__",
        (K::ClassMethod, "__get__") => "classmethod.__get__",
        (K::ClassMethod, "__init__") => "classmethod.__init__",
        (K::ClassMethod, "__repr__") => "classmethod.__repr__",
        (K::Super, "__get__") => "super.__get__",
        (K::Super, "__init__") => "super.__init__",
        (K::Super, "__repr__") => "super.__repr__",
        (K::Super, "__getattribute__") => "super.__getattribute__",
        _ => return None,
    })
}

/// `obj.<name>` for a descriptor type's own slot wrapper / method on an exact
/// native receiver: a bound builtin method calling the registry entry with
/// `target` prepended (`<method-wrapper '__get__' of staticmethod object ...>`).
pub(crate) fn bind_descriptor_type_slot(
    target: &Value,
    kind: crate::interpreter::BuiltinTypeClass,
    name: &str,
) -> Value {
    match descriptor_type_method_registry_name(kind, name) {
        Some(registry_name) => pyrust_builtins::bound_method::bound_method_for_descriptor(
            name,
            target.clone(),
            registry_name,
        ),
        None => Value::none(),
    }
}

/// Whether `name` is one of `kind`'s bindable slot wrappers / methods.
pub(crate) fn is_descriptor_type_method(
    kind: crate::interpreter::BuiltinTypeClass,
    name: &str,
) -> bool {
    descriptor_type_method_registry_name(kind, name).is_some()
}

/// Whether `registry_name` is one of the descriptor types' own methods, which
/// keep their exact registration (and `method-wrapper` presentation) when a
/// Python subclass instance binds them.
pub(crate) fn is_descriptor_type_registry_name(registry_name: &str) -> bool {
    matches!(
        registry_name,
        "property.__get__"
            | "property.__set__"
            | "property.__delete__"
            | "property.__init__"
            | "property.__getattribute__"
            | "property.__set_name__"
            | "property.getter"
            | "property.setter"
            | "property.deleter"
            | "staticmethod.__get__"
            | "staticmethod.__init__"
            | "staticmethod.__repr__"
            | "staticmethod.__call__"
            | "classmethod.__get__"
            | "classmethod.__init__"
            | "classmethod.__repr__"
            | "super.__get__"
            | "super.__init__"
            | "super.__repr__"
            | "super.__getattribute__"
    )
}
