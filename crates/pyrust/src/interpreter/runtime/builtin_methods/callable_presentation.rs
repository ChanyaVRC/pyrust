// ─────────────────────────────────────────────────────────────────────────────
// Helper free functions
// ─────────────────────────────────────────────────────────────────────────────

// `unalias_args_for_mutation` was removed in #448.  Its job was to
// satisfy the manual aliasing-safety contract that `as_list_mut` /
// `as_dict_mut` / `as_set_mut` documented.  With those accessors gone
// and the new scoped-borrow API in place (`list_with_mut`,
// `dict_with_mut`, `set_with_mut`, …), the dispatcher no longer holds
// a `&mut <storage>` across calls into the builtin, so no aliasing
// window exists to pre-empt.

/// Issue #2397: classify an unbound builtin-dunder `BuiltinFunction` name
/// (`"list.__len__"`, `"int.__add__"`, …) as a CPython *slot wrapper*
/// (`wrapper_descriptor`) and split it into `(type_name, dunder)`.
///
/// CPython exposes the type-level form of a slot dunder as a
/// `wrapper_descriptor` whose `repr` reads `<slot wrapper '__X__' of 'TYPE'
/// objects>` — but a handful of container slots are `method_descriptor`s
/// instead (`mp_subscript`/`sq_contains`/`__reversed__`), and those keep the
/// generic `builtin_function_or_method` presentation here.  This predicate is
/// the single seam that drives both the `repr` (line ~4348) and the
/// `type(...).__name__` (`builtins.rs::value_class`) for unbound slot dunders,
/// so they stay in lockstep.  The method_descriptor exception set mirrors
/// `runtime/builtin_methods::is_named_protocol_wrapper`. Verified against
/// `python3.12`.
///
/// Returns `None` for non-dunder builtin names (`"list.append"`), bare names
/// (`"len"`), and the method_descriptor container slots.
pub(crate) fn slot_wrapper_parts(name: &str) -> Option<(&str, &str)> {
    let (type_name, dunder) = name.rsplit_once('.')?;
    if !(dunder.starts_with("__") && dunder.ends_with("__") && dunder.len() > 4) {
        return None;
    }
    if matches!(
        type_name,
        "dict_keys" | "dict_items" | "dict_values" | "odict_keys" | "odict_items" | "odict_values"
    ) && matches!(dunder, "__repr__" | "__getattribute__")
    {
        return Some((type_name, dunder));
    }
    // Issue #2433: the object-inherited slot dunders.  CPython exposes these as
    // `wrapper_descriptor`s owned by `object` (`<slot wrapper '__init__' of
    // 'object' objects>`).  `__reduce__`/`__reduce_ex__`/`__sizeof__`/`__dir__`/
    // `__format__` are NOT here — they are `method_descriptor`s, handled by
    // `method_descriptor_parts`. `__new__`/`__init_subclass__`/`__subclasshook__`
    // are static/class builtins (`builtin_function_or_method`) and excluded.
    if type_name == "object" {
        return matches!(
            dunder,
            "__delattr__"
                | "__setattr__"
                | "__getattribute__"
                | "__init__"
                | "__str__"
                | "__hash__"
                | "__repr__"
                | "__eq__"
                | "__ne__"
                | "__lt__"
                | "__le__"
                | "__gt__"
                | "__ge__"
        )
        .then_some((type_name, dunder));
    }
    // Issue #2433: type-owned `__hash__`/`__repr__`/`__str__` (synthesised as
    // `BuiltinFunction("str.__hash__")` etc. by `primitive_owned_object_dunder`)
    // are `wrapper_descriptor`s (`<slot wrapper '__repr__' of 'str' objects>`).
    // `__format__` is a `method_descriptor` (handled by `method_descriptor_parts`).
    if matches!(dunder, "__hash__" | "__repr__" | "__str__")
        && matches!(
            type_name,
            "int"
                | "float"
                | "complex"
                | "str"
                | "bytes"
                | "bytearray"
                | "tuple"
                | "frozenset"
                | "list"
                | "dict"
                | "set"
                | "bool"
        )
    {
        return Some((type_name, dunder));
    }
    // Issue #2433: `int.__bool__`/`__float__`/`__int__` are int-owned slot
    // wrappers in CPython.  (`float.__bool__`/etc. are protocol-only here and
    // not exposed unbound, so only `int` reaches this row.)
    if type_name == "int" && matches!(dunder, "__bool__" | "__float__" | "__int__") {
        return Some((type_name, dunder));
    }
    // Issue #3326: `float.__int__`/`__float__` are float-owned slot wrappers.
    if type_name == "float" && matches!(dunder, "__float__" | "__int__") {
        return Some((type_name, dunder));
    }
    // Issue #2297: `int.__index__` is an int-owned slot wrapper in CPython
    // (`<slot wrapper '__index__' of 'int' objects>`).  Its siblings
    // `__round__`/`__trunc__`/`__floor__`/`__ceil__` are `method_descriptor`s
    // (handled by `method_descriptor_parts`), so only `__index__` lands here.
    if type_name == "int" && dunder == "__index__" {
        return Some((type_name, dunder));
    }
    // CPython models these container slots as `method_descriptor`, not
    // `wrapper_descriptor` — keep the generic presentation for them.
    // Issue #2399: `range.__reversed__` is a method_descriptor too.
    if matches!(
        (dunder, type_name),
        ("__getitem__", "list" | "dict")
            | ("__contains__", "dict" | "set" | "frozenset")
            | ("__reversed__", "list" | "dict" | "range")
    ) {
        return None;
    }
    // Issue #3816: the descriptor types own these slots
    // (`<slot wrapper '__get__' of 'property' objects>`).
    if matches!(
        type_name,
        "property" | "staticmethod" | "classmethod" | "super"
    ) && matches!(
        dunder,
        "__get__"
            | "__set__"
            | "__delete__"
            | "__init__"
            | "__getattribute__"
            | "__repr__"
            | "__call__"
    ) {
        return Some((type_name, dunder));
    }
    // Issue #3852: the concrete built-in iterator types own their
    // `tp_iternext` / `tp_getattro` slots
    // (`<slot wrapper '__next__' of 'list_iterator' objects>`); `__iter__` is
    // covered by the generic table below.
    if matches!(dunder, "__next__" | "__getattribute__")
        && NativeIteratorClass::concrete_iterator_type_by_full_name(type_name).is_some()
    {
        return Some((type_name, dunder));
    }
    // Issue #2399 / #3860: `range` and `slice` own `__hash__`/`__repr__`/
    // `__getattribute__` (and `range` owns `__bool__`) as slot wrappers.
    // (`__str__` is inherited from `object`, so it is excluded.)
    if (type_name == "range"
        && matches!(
            dunder,
            "__hash__" | "__bool__" | "__repr__" | "__getattribute__"
        ))
        || (type_name == "slice" && matches!(dunder, "__hash__" | "__repr__" | "__getattribute__"))
    {
        return Some((type_name, dunder));
    }
    // Issue #3870: `memoryview`, `code`, `frame`, `traceback`, `generator`,
    // `coroutine`, `async_generator`, and `cell` own their CPython 3.12.3 slot
    // wrappers (`<slot wrapper '__X__' of '<type>' objects>`).
    let is_opaque_slot = match type_name {
        "bytes" => dunder == "__buffer__",
        "bytearray" => matches!(dunder, "__buffer__" | "__release_buffer__"),
        "memoryview" => matches!(
            dunder,
            "__repr__" | "__hash__" | "__getattribute__" | "__buffer__" | "__release_buffer__"
        ),
        "code" => matches!(dunder, "__repr__" | "__hash__" | "__getattribute__"),
        "frame" => matches!(
            dunder,
            "__repr__" | "__getattribute__" | "__setattr__" | "__delattr__"
        ),
        "traceback" => dunder == "__getattribute__",
        "generator" => matches!(
            dunder,
            "__repr__" | "__getattribute__" | "__iter__" | "__next__" | "__del__"
        ),
        "coroutine" => matches!(
            dunder,
            "__repr__" | "__getattribute__" | "__del__" | "__await__"
        ),
        "async_generator" => matches!(
            dunder,
            "__repr__" | "__getattribute__" | "__del__" | "__aiter__" | "__anext__"
        ),
        "cell" => matches!(dunder, "__repr__" | "__getattribute__"),
        // Issue #3881: `type`, `function`, `method`, the 5 descriptor types,
        // `types.GenericAlias`, and `types.UnionType`.
        "type" => matches!(
            dunder,
            "__repr__"
                | "__call__"
                | "__getattribute__"
                | "__setattr__"
                | "__delattr__"
                | "__init__"
                | "__or__"
                | "__ror__"
        ),
        "function" => matches!(dunder, "__repr__" | "__call__" | "__get__"),
        "method" => matches!(
            dunder,
            "__repr__"
                | "__hash__"
                | "__call__"
                | "__getattribute__"
                | "__setattr__"
                | "__delattr__"
        ),
        "method_descriptor" | "wrapper_descriptor" | "classmethod_descriptor" => {
            matches!(
                dunder,
                "__repr__" | "__call__" | "__getattribute__" | "__get__"
            )
        }
        "member_descriptor" | "getset_descriptor" => matches!(
            dunder,
            "__repr__" | "__getattribute__" | "__get__" | "__set__" | "__delete__"
        ),
        "method-wrapper" | "builtin_function_or_method" => matches!(
            dunder,
            "__repr__" | "__hash__" | "__call__" | "__getattribute__"
        ),
        "module" => matches!(
            dunder,
            "__repr__" | "__getattribute__" | "__setattr__" | "__delattr__" | "__init__"
        ),
        "types.GenericAlias" => matches!(
            dunder,
            "__repr__" | "__hash__" | "__call__" | "__getattribute__"
        ),
        "types.UnionType" => matches!(dunder, "__repr__" | "__hash__" | "__getattribute__"),
        _ => false,
    };
    if is_opaque_slot {
        return Some((type_name, dunder));
    }
    // The closed set of dunders pyrust exposes unbound as slot wrappers
    // (`runtime/builtin_methods::slot_dunder_table` SLOT_ATTR rows, minus the
    // exceptions
    // above).  Listed here rather than reaching into the interpreter so the
    // predicate stays in `pyrust-core`; any divergence is caught by the
    // parity fixture's full hasattr/type matrix.
    const SLOT_WRAPPER_DUNDERS: &[&str] = &[
        "__len__",
        "__getitem__",
        "__setitem__",
        "__delitem__",
        "__contains__",
        "__add__",
        "__sub__",
        "__mul__",
        "__truediv__",
        "__floordiv__",
        "__mod__",
        "__rmod__",
        "__pow__",
        "__and__",
        "__rand__",
        "__or__",
        "__ror__",
        "__xor__",
        "__rxor__",
        // `nb_invert` (`int`/`bool`).
        "__invert__",
        // Issue #2536: the unary number-protocol slots (`nb_negative`/
        // `nb_positive`/`nb_absolute`), `nb_bool`, and the reflected arithmetic
        // slots.  U12 (#3838) exposes the same slots unbound on `int`/`bool`
        // and `float` (`int.__neg__`, `float.__radd__`, `str.__rmul__`, …);
        // `int`/`range` `__bool__` resolve via earlier type-specific arms.
        "__neg__",
        "__pos__",
        "__abs__",
        "__bool__",
        "__radd__",
        "__rmul__",
        "__rtruediv__",
        "__rfloordiv__",
        "__divmod__",
        "__rdivmod__",
        "__rpow__",
        "__rsub__",
        "__rlshift__",
        "__rrshift__",
        "__lshift__",
        "__rshift__",
        "__iadd__",
        "__imul__",
        "__ior__",
        "__iand__",
        "__isub__",
        "__ixor__",
        "__iter__",
        "__eq__",
        "__ne__",
        "__lt__",
        "__le__",
        "__gt__",
        "__ge__",
    ];
    if SLOT_WRAPPER_DUNDERS.contains(&dunder) {
        Some((type_name, dunder))
    } else {
        None
    }
}

/// The twelve built-in primitive types whose unbound C-level methods CPython
/// 3.12 exposes as `method_descriptor` / slot-wrapper descriptors.  Used to
/// distinguish a type-method `BuiltinFunction` name (`"list.append"`) from a
/// module function (`"math.sqrt"`, which stays `builtin_function_or_method`).
const PRIMITIVE_TYPE_NAMES: &[&str] = &[
    "list",
    "str",
    "bytes",
    "tuple",
    "bytearray",
    "dict",
    "set",
    "frozenset",
    "int",
    "bool",
    "float",
    "complex",
];

/// Issue #2422: classify an unbound builtin method `BuiltinFunction` name
/// (`"list.append"`, `"dict.__getitem__"`, …) as a CPython *method_descriptor*
/// and split it into `(type_name, method)`.
///
/// CPython exposes the unbound C-level methods of a built-in type as
/// `method_descriptor`s whose `repr` reads `<method '<m>' of '<type>'
/// objects>`.  This is distinct from the slot-wrapper dunders handled by
/// [`slot_wrapper_parts`] (`wrapper_descriptor`, `<slot wrapper …>`), which
/// take precedence here.  The single seam that drives the unbound `repr`
/// (line ~4354) and `type(...).__name__` (`builtins.rs::value_class`).
///
/// Scope (matches issue #2422): plain (non-dunder) methods of the twelve
/// primitive types (`append`, `upper`, `get`, …), plus the method_descriptor
/// container dunders `__getitem__` (list/dict), `__contains__`
/// (dict/set/frozenset), `__reversed__` (list/dict) — empirically the same
/// partition as [`slot_wrapper_parts`]'s exception set, verified against
/// `python3.12`.  Object-inherited dunders (`object.__reduce__`,
/// `str.__format__`, `__init__`/`__new__`/`__repr__`/`__hash__`, …) form a
/// larger separate CPython classification matrix and are deliberately out of
/// scope (still `builtin_function_or_method` here); see the #2422 follow-up.
///
/// Returns `None` for module functions (`"math.sqrt"`), bare names (`"len"`),
/// `object.*`-inherited names, slot-wrapper dunders, and the deferred dunders.
pub(crate) fn method_descriptor_parts(name: &str) -> Option<(&str, &str)> {
    let (type_name, method) = name.rsplit_once('.')?;
    if matches!(
        type_name,
        "dict_keys" | "dict_items" | "dict_values" | "odict_keys" | "odict_items" | "odict_values"
    ) && (method == "__reversed__"
        || method == "isdisjoint" && matches!(type_name, "dict_keys" | "dict_items"))
    {
        return Some((type_name, method));
    }
    // Issue #2399 / #3860: `range` and `slice` own these method_descriptors
    // (`range.__reversed__`/`__reduce__`/`count`/`index`, `slice.indices`/
    // `__reduce__`).
    if (type_name == "range" && matches!(method, "__reversed__" | "__reduce__" | "count" | "index"))
        || (type_name == "slice" && matches!(method, "indices" | "__reduce__"))
    {
        return Some((type_name, method));
    }
    // Issue #3870: `memoryview`, `code`, `frame`, `traceback`, `generator`,
    // `coroutine`, and `async_generator` own their CPython 3.12.3
    // `method_descriptor`s.
    let is_opaque_method = match type_name {
        "memoryview" => matches!(
            method,
            "release"
                | "tobytes"
                | "hex"
                | "tolist"
                | "cast"
                | "toreadonly"
                | "__enter__"
                | "__exit__"
        ),
        "code" => matches!(
            method,
            "__sizeof__" | "co_lines" | "co_positions" | "replace"
        ),
        "frame" => matches!(method, "clear" | "__sizeof__"),
        "traceback" => method == "__dir__",
        "generator" | "coroutine" => matches!(method, "send" | "throw" | "close" | "__sizeof__"),
        "async_generator" => matches!(method, "asend" | "athrow" | "aclose" | "__sizeof__"),
        // Issue #3881: `type`, `method`, descriptor types, `types.GenericAlias`.
        "type" => matches!(
            method,
            "mro"
                | "__subclasses__"
                | "__instancecheck__"
                | "__subclasscheck__"
                | "__dir__"
                | "__sizeof__"
        ),
        "method"
        | "method_descriptor"
        | "member_descriptor"
        | "wrapper_descriptor"
        | "method-wrapper"
        | "builtin_function_or_method" => method == "__reduce__",
        "module" => method == "__dir__",
        "types.GenericAlias" => matches!(
            method,
            "__mro_entries__"
                | "__instancecheck__"
                | "__subclasscheck__"
                | "__reduce__"
                | "__dir__"
        ),
        _ => false,
    };
    if is_opaque_method {
        return Some((type_name, method));
    }
    // Issue #3816: `<method 'setter' of 'property' objects>`.
    if type_name == "property" && matches!(method, "getter" | "setter" | "deleter" | "__set_name__")
    {
        return Some((type_name, method));
    }
    // Issue #3852: `<method '__length_hint__' of 'list_iterator' objects>`.
    if matches!(method, "__length_hint__" | "__reduce__" | "__setstate__")
        && NativeIteratorClass::concrete_iterator_type_by_full_name(type_name).is_some()
    {
        return Some((type_name, method));
    }
    // Issue #2433: `object.__reduce__`/`__reduce_ex__`/`__sizeof__`/`__dir__`/
    // `__format__` are the object-inherited *method_descriptor*s (`<method
    // '__reduce__' of 'object' objects>`).  `object` is not in
    // `PRIMITIVE_TYPE_NAMES`, so handle it before that guard.  The remaining
    // `object.*` dunders are slot wrappers (see `slot_wrapper_parts`) or static
    // builtins (`__new__`/`__init_subclass__`/`__subclasshook__`).
    if type_name == "object" {
        return matches!(
            method,
            "__reduce__"
                | "__reduce_ex__"
                | "__sizeof__"
                | "__dir__"
                | "__format__"
                | "__getstate__"
        )
        .then_some((type_name, method));
    }
    if !PRIMITIVE_TYPE_NAMES.contains(&type_name) {
        return None;
    }
    // Slot-wrapper dunders are `wrapper_descriptor`, not method_descriptor.
    if slot_wrapper_parts(name).is_some() {
        return None;
    }
    // Issue #2433: type-owned `__format__` (`str`/`int`/`float`, synthesised by
    // `primitive_owned_object_dunder`) is a `method_descriptor`
    // (`<method '__format__' of 'str' objects>`), unlike the sibling
    // `__hash__`/`__repr__`/`__str__` slot wrappers handled above.
    if method == "__format__" {
        return Some((type_name, method));
    }
    let is_dunder = method.starts_with("__") && method.ends_with("__") && method.len() > 4;
    if is_dunder {
        // The method_descriptor container dunders, plus the int/float numeric
        // method_descriptors (issue #2297/#2481): `int`/`float`.`__round__`/
        // `__trunc__`/`__floor__`/`__ceil__` are `method_descriptor`s in CPython
        // (`<method '__round__' of 'int' objects>`), unlike the sibling
        // `int.__index__` slot wrapper (handled by `slot_wrapper_parts`).
        if matches!(
            (method, type_name),
            ("__getitem__", "list" | "dict")
                | ("__contains__", "dict" | "set" | "frozenset")
                | ("__reversed__", "list" | "dict")
                | (
                    "__round__" | "__trunc__" | "__floor__" | "__ceil__",
                    "int" | "float"
                )
                // Issue #3326: `<method '__complex__' of 'complex' objects>`.
                | ("__complex__", "complex")
                | ("__bytes__", "bytes")
                | ("__alloc__", "bytearray")
        ) {
            return Some((type_name, method));
        }
        return None;
    }
    // Plain (non-dunder) builtin method: `list.append`, `str.upper`, …
    Some((type_name, method))
}

/// Return the Python-facing callable category and display components for an
/// interpreter-owned builtin dispatch key.
///
/// The core value representation consumes this typed result through an
/// installed callback. Concrete Python type/method tables stay here with the
/// builtin provider; core neither parses dotted keys nor names Python APIs.
pub(crate) fn builtin_callable_presentation(
    name: &str,
) -> pyrust_core::BuiltinCallablePresentation<'_> {
    if let Some((owner, name)) = slot_wrapper_parts(name) {
        return pyrust_core::BuiltinCallablePresentation::WrapperDescriptor { owner, name };
    }
    if let Some((owner, name)) = method_descriptor_parts(name) {
        return pyrust_core::BuiltinCallablePresentation::MethodDescriptor { owner, name };
    }
    let python_name = match crate::builtin_registry::lookup_metadata(name) {
        Some(metadata)
            if metadata.kind == crate::builtin_registry::BuiltinCallableKind::ModuleFunction =>
        {
            metadata.python_name()
        }
        _ => name,
    };
    pyrust_core::BuiltinCallablePresentation::Function { name: python_name }
}
