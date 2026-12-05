/// Identify the lightweight `__class_getitem__` sentinels installed on native
/// collection classes. Typing special forms register real callables instead.
pub(crate) fn is_builtin_class_getitem_sentinel(method: &Value) -> bool {
    matches!(
        method.kind(),
        ValueKind::BuiltinFunction(name) if name.ends_with(".__class_getitem__")
    )
}

pub(crate) fn make_builtin_generic_alias(class: Rc<RefCell<PyClass>>, index: Value) -> Value {
    let type_arguments = if matches!(index.kind(), ValueKind::Tuple(_)) {
        index
    } else {
        Value::tuple(vec![index])
    };
    pyrust_builtins::generic_alias::generic_alias(Value::py_class(class), type_arguments)
}

/// Install a C-style PEP 585 `__class_getitem__` `classmethod_descriptor`
/// backed by `types._Py_GenericAlias` on `class` (matching CPython's
/// `Py_GenericAlias` slot on C-implemented types).
pub(crate) fn install_native_class_getitem(class: &Rc<RefCell<PyClass>>) {
    let descriptor = pyrust_builtins::classmethod::native_class_method_descriptor(
        Value::builtin_function("types._Py_GenericAlias"),
        class,
        "__class_getitem__",
    );
    class
        .borrow_mut()
        .attrs
        .insert("__class_getitem__".to_string(), descriptor);
}

/// Install `__class_getitem__ = classmethod(types.GenericAlias)` on `class`
/// (matching CPython's pure-Python stdlib classes).
pub(crate) fn install_classmethod_generic_alias(class: &Rc<RefCell<PyClass>>) {
    let generic_alias = Value::py_class(generic_alias_class_singleton());
    let descriptor = pyrust_builtins::classmethod::class_method_any(generic_alias);
    class
        .borrow_mut()
        .attrs
        .insert("__class_getitem__".to_string(), descriptor);
}
