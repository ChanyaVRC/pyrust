/// Return the Python class object for any runtime value.
///
/// This is the shared source of truth for `type(obj)` and `obj.__class__`;
/// builtin functions consume it but do not own the object-model mapping.
pub(crate) fn value_class(value: &Value) -> Value {
    if let Some(class) = crate::interpreter::primitive_class_value_for(value) {
        return class;
    }
    if let Some(instance) = value.as_py_instance_rc() {
        return Value::py_class(Rc::clone(&instance.borrow().class));
    }
    if let Some(class) = primitive_class_for_value(value) {
        return Value::py_class(class);
    }

    match value.kind() {
        ValueKind::PyClass(class) => {
            let metatype = class.borrow().metatype.clone();
            Value::py_class(metatype.unwrap_or_else(type_class_singleton))
        }
        ValueKind::UserFunction(function) => match function.kind {
            UserFunctionKind::StaticMethod => {
                Value::py_class(BuiltinTypeClass::StaticMethod.singleton())
            }
            UserFunctionKind::ClassMethod => {
                Value::py_class(BuiltinTypeClass::ClassMethod.singleton())
            }
            _ => Value::py_class(function_type_singleton()),
        },
        ValueKind::BoundMethod { .. } | ValueKind::ClassBoundMethod { .. } => {
            Value::py_class(method_type_singleton())
        }
        ValueKind::BuiltinFunction(name) => {
            type_token_value(pyrust_core::builtin_callable_presentation(name).type_name())
        }
        ValueKind::PyModule(_) => Value::py_class(module_type_singleton()),
        ValueKind::SuperProxy { .. }
        | ValueKind::SuperProxyClass { .. }
        | ValueKind::SuperProxyUnbound { .. } => {
            Value::py_class(BuiltinTypeClass::Super.singleton())
        }
        ValueKind::Generator(cell) => {
            // A generator / coroutine / async generator answers from its
            // immutable kind tag.  Reading the state instead used to abort the
            // process whenever the question was asked from inside the running
            // body (`type(g)` via a callback), because the resume path holds
            // the cell mutably checked out for the whole of it (#2978).
            if let Some(name) = cell.kind().frame_type_name() {
                return type_token_value(name);
            }
            // Built-in iterators drop the cell before running user code, so
            // their concrete cursor type is always readable here.
            let state = cell.borrow();
            if state.downcast_ref::<MapIter>().is_some() {
                Value::py_class(BuiltinTypeClass::Map.singleton())
            } else if state.downcast_ref::<FilterIter>().is_some() {
                Value::py_class(BuiltinTypeClass::Filter.singleton())
            } else if let Some(iterator) = state.downcast_ref::<ProviderIterator>() {
                iterator
                    .class()
                    .map(Value::py_class)
                    .unwrap_or_else(|| type_token_value(iterator.fallback_class_name()))
            } else if state.downcast_ref::<EnumerateIter>().is_some() {
                Value::py_class(BuiltinTypeClass::Enumerate.singleton())
            } else if state.downcast_ref::<ZipIter>().is_some() {
                Value::py_class(BuiltinTypeClass::Zip.singleton())
            } else if state.downcast_ref::<CallableIter>().is_some() {
                Value::py_class(NativeIteratorClass::CallableIterator.singleton())
            } else if let Some(iterator) = state.downcast_ref::<GetItemIter>() {
                // A negative step marks the generic `reversed(seq)` cursor,
                // whose CPython type is the `reversed` class itself.
                if iterator.step < 0 {
                    Value::py_class(BuiltinTypeClass::Reversed.singleton())
                } else {
                    Value::py_class(NativeIteratorClass::SequenceIterator.singleton())
                }
            } else if state.downcast_ref::<RangeIter>().is_some() {
                Value::py_class(NativeIteratorClass::RangeIterator.singleton())
            } else if state.downcast_ref::<BigRangeIter>().is_some() {
                Value::py_class(NativeIteratorClass::LongRangeIterator.singleton())
            } else if let Some(native) = state.downcast_ref::<NativeIterFrame>() {
                // `reversed(tuple/str/bytes/bytearray)` reports the `reversed`
                // class in CPython; the per-type cursors (`list_reverseiterator`,
                // `dict_keyiterator`, …) are their own concrete classes
                // (#3852).  Other native frames (`generator`, module-owned
                // cursors) keep their name tokens.
                NativeIteratorClass::of_frame(native)
                    .map(NativeIteratorClass::singleton)
                    .or_else(|| builtin_type_class_by_name(native.type_name))
                    .map(Value::py_class)
                    .unwrap_or_else(|| type_token_value(native.type_name))
            } else if state.downcast_ref::<AsyncGenASend>().is_some() {
                Value::builtin_function("async_generator_asend")
            } else if state.downcast_ref::<AnextAwaitable>().is_some() {
                Value::builtin_function("anext_awaitable")
            } else {
                type_token_value("generator")
            }
        }
        ValueKind::BuiltinObject { ops, .. } => {
            if pyrust_builtins::super_bound_builtin::as_super_bound_builtin(value).is_some() {
                return type_token_value("builtin_function_or_method");
            }
            if pyrust_builtins::classmethod::as_class_bound_any(value).is_some()
                || pyrust_builtins::classmethod::as_bound_method_any(value).is_some()
            {
                return Value::py_class(method_type_singleton());
            }
            if pyrust_builtins::bound_method::is_method_wrapper(value) {
                return type_token_value("method-wrapper");
            }
            if pyrust_builtins::generic_alias::is_generic_alias(value) {
                // `collections.abc.Callable[...]` is CPython's
                // `_CallableGenericAlias` subclass of `types.GenericAlias`.
                if let Some(class) = pyrust_builtins::generic_alias::callable_alias_class_of(value)
                {
                    return Value::py_class(class);
                }
                // `typing.Union[...]` / `Optional[...]` are `_UnionGenericAlias`
                // instances once `typing` has registered that class.
                if let Some(class) = pyrust_builtins::generic_alias::union_alias_class_of(value) {
                    return Value::py_class(class);
                }
                return Value::py_class(generic_alias_class_singleton());
            }
            // Issue #3000: `slice` is a real class in CPython, so `type(a[1:2])`
            // must be `<class 'slice'>` rather than a `BuiltinFunction` token.
            if pyrust_builtins::slice::is_slice_ops(ops) {
                return Value::py_class(BuiltinTypeClass::Slice.singleton());
            }
            if pyrust_builtins::memoryview::is_memoryview_ops(ops) {
                return Value::py_class(BuiltinTypeClass::MemoryView.singleton());
            }
            // Issue #3816: exact descriptor-type instances report their real
            // classes.  A `prop.setter` partial is an internal accessor, not a
            // property, so it keeps its token.
            if let Some(kind) = crate::interpreter::descriptor_type_of_builtin_object(value) {
                return Value::py_class(kind.singleton());
            }
            type_token_value(ops.type_name())
        }
        ValueKind::Bool(_)
        | ValueKind::Int(_)
        | ValueKind::BigInt(_)
        | ValueKind::Float(_)
        | ValueKind::Str(_)
        | ValueKind::List(_)
        | ValueKind::Tuple(_)
        | ValueKind::Dict(_)
        | ValueKind::Set(_)
        | ValueKind::Bytes(_)
        | ValueKind::Complex(_, _)
        | ValueKind::None
        | ValueKind::NotImplemented
        | ValueKind::Ellipsis
        | ValueKind::Range { .. }
        | ValueKind::BigRange { .. }
        | ValueKind::PyInstance(_) => {
            unreachable!("primitive_class_for_value should have handled this variant")
        }
    }
}

/// The `PyClass` that `type(value)` yields, or `None` when this value's type is
/// still modelled as a `BuiltinFunction` name token (`async_generator_asend`,
/// `anext_awaitable`, …).
///
/// Lets `issubclass`-style class walks share [`value_class`]'s mapping instead
/// of maintaining a second, drifting copy of it.
pub(crate) fn value_class_object(value: &Value) -> Option<Rc<RefCell<PyClass>>> {
    match value_class(value).kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        _ => None,
    }
}
