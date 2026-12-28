// Attribute surfaces owned by concrete builtin callable/object adapters.

/// `__doc__` of a native-Rust bound method (`Cmd().do_help`) or bound
/// classmethod (`TarFile.open`): the docstring registered for the callable
/// the receiver's class resolves `method_name` to, or CPython 3.12.3's
/// generated stdlib docstring for the defining native class (#3989).
fn native_bound_method_doc(method_name: &str, receiver: &Value) -> Option<&'static str> {
    let class = match receiver.kind() {
        ValueKind::PyInstance(instance) => Rc::clone(&instance.borrow().class),
        ValueKind::PyClass(class) => Rc::clone(class),
        _ => return None,
    };
    let callable = lookup_class_attr(&class, method_name)?;
    let from_callable = match callable.kind() {
        ValueKind::BuiltinFunction(registry_key) => registered_doc(registry_key).flatten(),
        _ => pyrust_builtins::classmethod::with_class_method_any(&callable, |cm| {
            let ValueKind::BuiltinFunction(registry_key) = cm.wrapped.kind() else {
                return None;
            };
            registered_doc(registry_key).flatten()
        })
        .flatten(),
    };
    if from_callable.is_some() {
        return from_callable;
    }
    for base in c3_linearize_classes(&class) {
        let borrowed = base.borrow();
        if !borrowed.attrs.contains_key(method_name) {
            continue;
        }
        let mod_name = borrowed.attrs.get("__module__").and_then(Value::as_str)?;
        return crate::stdlib_doc::lookup_class_attr(
            mod_name,
            &borrowed.qualname,
            &borrowed.name,
            method_name,
        );
    }
    None
}

/// `__doc__` of the builtin registered as `registry_key`: CPython 3.12.3's
/// generated builtin table (#3887), else the generated stdlib docstring table
/// (#3989), else per-module native metadata (which also supplies platform-
/// specific `#[cfg(unix)]`/`#[cfg(windows)]` docstrings intentionally omitted
/// from the OS-independent blob).  `None` when none knows the callable.
#[cold]
fn registered_doc(registry_key: &str) -> Option<Option<&'static str>> {
    pyrust_builtins::builtin_doc::for_key(registry_key)
        .filter(Option::is_some)
        .or_else(|| crate::stdlib_doc::for_registry_key(registry_key).map(Some))
        .or_else(|| pyrust_builtins::builtin_doc::for_key(registry_key))
        .or_else(|| crate::builtin_registry::native_callable_doc(registry_key))
}

/// `__doc__` of the native method `method_name` bound to `receiver`
/// (`"a".split`, `(1).__add__`, `MyList().append`): CPython 3.12.3's docstring
/// of the routine the first built-in or `types` C type in the receiver's MRO
/// resolves that name to, past user classes that do not define it (#3887).
#[cold]
fn native_method_doc(receiver: &Value, method_name: &str) -> Option<Option<&'static str>> {
    let class = value_class(receiver);
    let ValueKind::PyClass(class) = class.kind() else {
        return None;
    };
    for base in c3_linearize_classes(class) {
        let is_types_c_class = {
            let borrowed = base.borrow();
            borrowed
                .attrs
                .get("__module__")
                .and_then(Value::as_str)
                .is_some_and(|m| m == "types")
        };
        if class_has_builtin_type_metadata(&base) || is_types_c_class {
            let name = base.borrow().name.clone();
            if pyrust_builtins::builtin_doc::type_doc(&name).is_some() {
                pyrust_builtins::builtin_doc::defining_type(&name, method_name)?;
                return pyrust_builtins::builtin_doc::method(&name, method_name);
            }
        }
        let borrowed = base.borrow();
        let native_module_class = borrowed
            .attrs
            .get("__module__")
            .and_then(Value::as_str)
            .is_some_and(Interpreter::is_native_module_name);
        if native_module_class || borrowed.attrs.contains_key(method_name) {
            return None;
        }
    }
    None
}

/// A `__text_signature__` as its Python value: the signature string, or
/// `None` for a C callable without one (#3796).
fn text_signature_value(signature: Option<&'static str>) -> Value {
    signature.map_or_else(Value::none, Value::string)
}

/// `__text_signature__` of the builtin registered as `registry_key`: its
/// registered native metadata, else CPython's C signature for that name.
/// `None` when neither knows the callable.
fn registered_text_signature(registry_key: &str) -> Option<Value> {
    crate::builtin_registry::native_callable_attr(registry_key, "__text_signature__").or_else(
        || pyrust_builtins::text_signature::for_key(registry_key).map(text_signature_value),
    )
}

/// `__text_signature__` of the native method `method_name` bound to
/// `receiver` (`"a".split`, `(1).__add__`, `MyList().append`): CPython's
/// signature of the routine the first built-in type in the receiver's MRO
/// resolves that name to, past user classes that do not define it.  `None`
/// when a user class defines the name itself, when a native module's class
/// comes first (CPython may override the method there: `OrderedDict().pop`
/// is not `dict.pop`), or when no built-in type defines it; such methods keep
/// their registered metadata.
fn native_method_text_signature(
    receiver: &Value,
    method_name: &str,
) -> Option<Option<&'static str>> {
    let class = value_class(receiver);
    let ValueKind::PyClass(class) = class.kind() else {
        return None;
    };
    for base in c3_linearize_classes(class) {
        if class_has_builtin_type_metadata(&base) {
            let name = base.borrow().name.clone();
            if pyrust_builtins::text_signature::type_signature(&name).is_some() {
                // CPython's own MRO of this C type decides the rest.
                pyrust_builtins::text_signature::defining_type(&name, method_name)?;
                return pyrust_builtins::text_signature::method(&name, method_name);
            }
        }
        let borrowed = base.borrow();
        let native_module_class = borrowed
            .attrs
            .get("__module__")
            .and_then(Value::as_str)
            .is_some_and(Interpreter::is_native_module_name);
        if native_module_class || borrowed.attrs.contains_key(method_name) {
            return None;
        }
    }
    None
}

/// A class-level method of either union spelling, bound to `target`: the
/// native `types.UnionType` slots for `int | str`, or the own methods of
/// `typing._UnionGenericAlias` for `typing.Union[...]` (issue #3753).
fn union_class_method(target: &Value, name: &str) -> Option<Value> {
    let descriptor = if pyrust_builtins::union_type::is_union_type(target) {
        crate::interpreter::union_type_class_method(name)?
    } else {
        let class = pyrust_builtins::generic_alias::union_alias_class_of(target)?;
        class.borrow().attrs.get(name).cloned()?
    };
    let ValueKind::BuiltinFunction(registry_name) = descriptor.kind() else {
        return None;
    };
    Some(pyrust_builtins::bound_method::bound_method_for_descriptor(
        name,
        target.clone(),
        registry_name,
    ))
}

/// Bind class-level attributes whose behavior is specific to a concrete
/// built-in rather than to Python's generic descriptor protocol.
pub(crate) fn bind_builtin_class_special(
    class: &Rc<RefCell<PyClass>>,
    name: &str,
) -> Option<Value> {
    // Numeric-tower read-only properties and `conjugate` are concrete builtin
    // descriptors. Determine their owner from primitive singleton identity,
    // not from a Python-visible class name: `class int: pass` must not acquire
    // int's C descriptors, while bool and genuine int/float subclasses inherit
    // them from the canonical base.
    if matches!(
        name,
        "real" | "imag" | "numerator" | "denominator" | "conjugate"
    ) {
        let owner = c3_linearize_classes(class)
            .into_iter()
            .filter_map(|candidate| primitive_class_kind(&candidate))
            .find(|kind| matches!(kind, PrimitiveClassKind::Int | PrimitiveClassKind::Float));
        return match (owner, name) {
            (Some(PrimitiveClassKind::Int), "real") => Some(
                pyrust_builtins::numeric_attrs_descriptor::getset_descriptor(
                    "real",
                    PrimitiveClassKind::Int.canonical_name(),
                ),
            ),
            (Some(PrimitiveClassKind::Int), "imag") => Some(
                pyrust_builtins::numeric_attrs_descriptor::getset_descriptor(
                    "imag",
                    PrimitiveClassKind::Int.canonical_name(),
                ),
            ),
            (Some(PrimitiveClassKind::Int), "numerator") => Some(
                pyrust_builtins::numeric_attrs_descriptor::getset_descriptor(
                    "numerator",
                    PrimitiveClassKind::Int.canonical_name(),
                ),
            ),
            (Some(PrimitiveClassKind::Int), "denominator") => Some(
                pyrust_builtins::numeric_attrs_descriptor::getset_descriptor(
                    "denominator",
                    PrimitiveClassKind::Int.canonical_name(),
                ),
            ),
            (Some(PrimitiveClassKind::Int), "conjugate") => Some(
                pyrust_builtins::numeric_attrs_descriptor::method_descriptor(
                    "conjugate",
                    PrimitiveClassKind::Int.canonical_name(),
                ),
            ),
            (Some(PrimitiveClassKind::Float), "real") => Some(
                pyrust_builtins::numeric_attrs_descriptor::getset_descriptor(
                    "real",
                    PrimitiveClassKind::Float.canonical_name(),
                ),
            ),
            (Some(PrimitiveClassKind::Float), "imag") => Some(
                pyrust_builtins::numeric_attrs_descriptor::getset_descriptor(
                    "imag",
                    PrimitiveClassKind::Float.canonical_name(),
                ),
            ),
            (Some(PrimitiveClassKind::Float), "conjugate") => Some(
                pyrust_builtins::numeric_attrs_descriptor::method_descriptor(
                    "conjugate",
                    PrimitiveClassKind::Float.canonical_name(),
                ),
            ),
            _ => None,
        };
    }
    None
}

/// Materialise a fresh bound builtin from a native-classmethod cache plan.
///
/// Descriptor representation remains private to the builtins boundary; the
/// attribute fast path consumes only this typed operation.
pub(crate) fn bind_cached_native_class_method(
    plan: &NativeClassMethodCachePlan,
    class: Rc<RefCell<PyClass>>,
) -> Option<Value> {
    pyrust_builtins::classmethod::bind_cached_native_class_method(plan, class)
}

/// Apply a cached `BuiltinFunction` class attribute to an instance.
///
/// `Some(value)` is a cache-safe result. `None` asks the fast path to fall
/// through to generic lookup so it can raise the full descriptor receiver
/// error. Registry-key spelling is interpreted only by
/// [`builtin_callable_metadata`], never by the cache.
pub(crate) fn bind_builtin_attribute(
    function: Value,
    instance: Rc<RefCell<PyInstance>>,
) -> Option<Value> {
    let registry_key = match function.kind() {
        ValueKind::BuiltinFunction(registry_key) => Some(registry_key),
        _ => None,
    };
    let Some(registry_key) = registry_key else {
        return Some(function);
    };
    let metadata = builtin_callable_metadata(registry_key);
    if metadata.kind != crate::builtin_registry::BuiltinCallableKind::MethodDescriptor {
        return Some(function);
    }
    if let Some(owner_tag) = metadata.descriptor_owner_tag() {
        let actual_class = Rc::clone(&instance.borrow().class);
        let owner = canonical_class_by_tag(owner_tag);
        if !class_is_subclass_of(&actual_class, &owner) {
            return None;
        }
    }
    Some(pyrust_builtins::bound_method::bound_method(
        metadata.python_name().to_string(),
        Value::py_instance(instance),
    ))
}

/// Adapt a method exposed by a stdlib subclass that re-owns selected
/// primitive descriptors.
///
/// PyRust implements `collections.OrderedDict` in Python, while CPython
/// exposes several of its methods as C `method_descriptor`s owned by the
/// `OrderedDict` class. Keep that concrete compatibility table in the builtin
/// adapter domain so generic class-attribute routing only consumes the typed
/// decision.
pub(crate) fn adapt_builtin_subclass_method(
    class: &Rc<RefCell<PyClass>>,
    name: &str,
    value: Value,
) -> Value {
    if is_primitive_class(class) {
        return value;
    }
    let Some(owner) = ordered_dict_owner(class) else {
        return value;
    };
    let owns = matches!(
        name,
        "clear"
            | "pop"
            | "popitem"
            | "update"
            | "setdefault"
            | "copy"
            | "keys"
            | "values"
            | "items"
            | "move_to_end"
    );
    if !owns {
        return value;
    }
    pyrust_builtins::unbound_method_descriptor::unbound_method_descriptor(
        Value::py_class(owner),
        name.to_string(),
        value,
    )
}

/// Resolve the semantic callable category and Python presentation for a
/// `BuiltinFunction`.
///
/// Registered callables carry authoritative metadata emitted by
/// `pyrust-derive`.  A small number of interpreter-owned synthetic descriptors
/// (notably generator methods) are intentionally not registry dispatch
/// entries; their legacy dotted representation is interpreted only here, at
/// the concrete builtin adapter boundary.  Generic attribute/cache code must
/// consume this typed result rather than infer semantics from punctuation in a
/// dispatch key.
/// Bind a non-data descriptor owned by `type` onto a class receiver when the
/// class's own MRO does not define `name` (issue #3881).
#[cold]
#[inline(never)]
pub(crate) fn bind_type_metaclass_fallback(
    class: &Rc<RefCell<PyClass>>,
    name: &str,
) -> Option<Value> {
    match name {
        "__instancecheck__" => Some(pyrust_builtins::bound_method::bound_method_for_descriptor(
            "__instancecheck__",
            Value::py_class(Rc::clone(class)),
            "type.__instancecheck__",
        )),
        "__subclasscheck__" => Some(pyrust_builtins::bound_method::bound_method_for_descriptor(
            "__subclasscheck__",
            Value::py_class(Rc::clone(class)),
            "type.__subclasscheck__",
        )),
        "__or__" => Some(pyrust_builtins::bound_method::bound_method_for_descriptor(
            "__or__",
            Value::py_class(Rc::clone(class)),
            "type.__or__",
        )),
        "__ror__" => Some(pyrust_builtins::bound_method::bound_method_for_descriptor(
            "__ror__",
            Value::py_class(Rc::clone(class)),
            "type.__ror__",
        )),
        "__prepare__" => {
            let meta = crate::interpreter::metaclass_of(class);
            let qualname = format!("{}.__prepare__", meta.borrow().qualname);
            Some(
                pyrust_builtins::native_builtin_callable::native_class_builtin(
                    Value::builtin_function("type.__prepare__"),
                    Value::py_class(meta),
                    Rc::new("__prepare__".to_string()),
                    Rc::new(qualname),
                ),
            )
        }
        _ => None,
    }
}

/// Bind a `types.MethodType` object-protocol method onto a bound-method
/// receiver (issue #3881).
#[cold]
#[inline(never)]
pub(crate) fn bind_method_object_protocol(target: &Value, name: &str) -> Option<Value> {
    match name {
        "__reduce__" => Some(pyrust_builtins::bound_method::bound_method_for_descriptor(
            "__reduce__",
            target.clone(),
            "method.__reduce__",
        )),
        _ => None,
    }
}

/// Resolve the owning `PyClass` for a builtin descriptor's owner name
/// (`"object"`, `"type"`, primitive types like `"list"`/`"int"`/`"str"`, or
/// dictionary views). Used by `__objclass__` and descriptor `__get__`
/// validation (issue #2964).
pub(super) fn resolve_builtin_owner_class(
    owner: &str,
) -> Option<Rc<std::cell::RefCell<pyrust_core::PyClass>>> {
    match owner {
        "object" => Some(crate::interpreter::object_class_singleton()),
        "type" => Some(crate::interpreter::type_class_singleton()),
        "function" => Some(crate::interpreter::function_type_singleton()),
        "method" => Some(crate::interpreter::method_type_singleton()),
        "module" => Some(crate::interpreter::module_type_singleton()),
        "property" => Some(crate::interpreter::BuiltinTypeClass::Property.singleton()),
        "staticmethod" => Some(crate::interpreter::BuiltinTypeClass::StaticMethod.singleton()),
        "classmethod" => Some(crate::interpreter::BuiltinTypeClass::ClassMethod.singleton()),
        "super" => Some(crate::interpreter::BuiltinTypeClass::Super.singleton()),
        "types.GenericAlias" => Some(crate::interpreter::generic_alias_class_singleton()),
        "range" => Some(crate::interpreter::range_class_singleton()),
        "slice" => Some(crate::interpreter::BuiltinTypeClass::Slice.singleton()),
        "memoryview" => Some(crate::interpreter::BuiltinTypeClass::MemoryView.singleton()),
        _ => crate::interpreter::primitive_class_by_name(owner)
            .or_else(|| dict_view_class_by_name(owner))
            .or_else(|| crate::interpreter::lookup_exc_class(owner))
            .or_else(|| {
                crate::interpreter::OpaqueTypeClass::from_token(owner)
                    .map(crate::interpreter::OpaqueTypeClass::singleton)
            })
            // The concrete iterator types own their slot wrappers and method
            // descriptors too (`list_iterator.__next__.__objclass__`, #3852).
            .or_else(|| {
                NativeIteratorClass::concrete_iterator_type_by_full_name(owner)
                    .map(NativeIteratorClass::singleton)
            }),
    }
}

pub(crate) fn builtin_callable_metadata(
    name: &'static str,
) -> crate::builtin_registry::BuiltinCallableMetadata {
    crate::builtin_registry::lookup_metadata(name).unwrap_or_else(|| {
        let Some((owner_qualname, _)) = name.rsplit_once('.') else {
            return crate::builtin_registry::BuiltinCallableMetadata::module_function(
                "builtins", name,
            );
        };
        let owner = owner_qualname.rsplit('.').next().unwrap_or(owner_qualname);
        let canonical_owner = if owner == "object" {
            Some(pyrust_core::CanonicalClassTag::Object)
        } else {
            pyrust_core::CanonicalClassTag::from_primitive_name(owner)
        };
        match canonical_owner {
            Some(owner) => {
                crate::builtin_registry::BuiltinCallableMetadata::canonical_method_descriptor(
                    "builtins", name, owner,
                )
            }
            None => crate::builtin_registry::BuiltinCallableMetadata::method_descriptor(
                "builtins", name,
            ),
        }
    })
}

impl Interpreter {
    pub(super) fn get_property_attribute(&mut self, target: &Value, name: &str) -> Result<Value> {
        let (fget_val, fset_val, fdel_val, doc_val) =
            pyrust_builtins::property::with_property(target, |s| {
                (
                    (*s.fget).clone(),
                    (*s.fset).clone(),
                    (*s.fdel).clone(),
                    s.doc.clone(),
                )
            })
            .expect("guard checked above");
        match name {
            "fget" => Ok(fget_val),
            "fset" => Ok(fset_val),
            "fdel" => Ok(fdel_val),
            // `property.__doc__` is the explicit `doc=` argument if one
            // was given, otherwise the getter's docstring (CPython
            // copies `fget.__doc__` into the property).  `None` when
            // neither is available (issue #1961).
            "__doc__" => Ok(match doc_val {
                Some(d) => d,
                None => match fget_val.kind() {
                    ValueKind::UserFunction(func) => func.doc.borrow().clone(),
                    // A non-function getter (e.g. a native abstract-method
                    // descriptor) may still carry its own `__doc__`.
                    _ if !fget_val.is_none() => self
                        .get_attr(&fget_val, "__doc__")
                        .unwrap_or_else(|_| Value::none()),
                    _ => Value::none(),
                },
            }),
            // `property.__isabstractmethod__`: true when any accessor is
            // itself flagged abstract (CPython `property_get___isabstractmethod__`).
            "__isabstractmethod__" => {
                for accessor in [&fget_val, &fset_val, &fdel_val] {
                    if accessor.is_none() {
                        continue;
                    }
                    if let Ok(flag) = self.get_attr(accessor, "__isabstractmethod__")
                        && self.truthy_value(&flag)?
                    {
                        return Ok(Value::bool_(true));
                    }
                }
                Ok(Value::bool_(false))
            }
            // The `property` type's own slot wrappers and methods, bound to
            // this object (issue #3816): `p.setter` is
            // `<built-in method setter of property object at ...>` and
            // `p.__get__` a method-wrapper; both call the registry entry.
            _ if is_descriptor_type_method(
                crate::interpreter::BuiltinTypeClass::Property,
                name,
            ) =>
            {
                Ok(bind_descriptor_type_slot(
                    target,
                    crate::interpreter::BuiltinTypeClass::Property,
                    name,
                ))
            }
            _ => self.get_builtin_object_attribute(target, name),
        }
    }

    pub(super) fn get_builtin_function_attribute(
        &mut self,
        target: &Value,
        func_name: &'static str,
        name: &str,
    ) -> Result<Value> {
        // __name__ / __qualname__ / __module__ on builtin functions.
        //
        let metadata = builtin_callable_metadata(func_name);
        let slot_parts = slot_wrapper_parts(func_name);
        let method_parts = if slot_parts.is_none() {
            method_descriptor_parts(func_name)
        } else {
            None
        };
        let is_slot_wrapper = slot_parts.is_some();
        let is_method_desc = method_parts.is_some();
        let is_legacy_type_token = matches!(func_name, "generator" | "str" | "property");
        // A distinct builtin object (`Value::fresh_builtin_function`) may carry
        // its own presentation, e.g. the per-class methods
        // `collections.namedtuple()` generates.
        if let Some(function) = target.as_function_rc() {
            match name {
                "__name__" if function.name_overrides.borrow().is_some() => {
                    return Ok(Value::string(function.effective_name()));
                }
                "__qualname__" if function.name_overrides.borrow().is_some() => {
                    return Ok(Value::string(function.effective_qualname()));
                }
                "__doc__" if !function.doc.borrow().is_none() => {
                    return Ok(function.doc.borrow().clone());
                }
                "__defaults__" if function.defaults_override.borrow().is_some() => {
                    return Ok(function.defaults_value());
                }
                _ => {}
            }
            // Attributes a native module stored on its own distinct function
            // object (the `__wrapped__` of a `dataclasses`-generated
            // `__repr__`).
            if let Some(attrs) = function.attrs.borrow().as_ref().map(Rc::clone)
                && let Some(value) = attrs
                    .borrow()
                    .as_dict()
                    .and_then(|dict| dict.get(&crate::value::PyKey::str_from(name)).cloned())
            {
                return Ok(value);
            }
        }
        if name == "__name__" {
            return Ok(Value::string(metadata.python_name()));
        }
        if name == "__qualname__" {
            if let Some((owner, method)) = slot_parts.or(method_parts) {
                let owner_qual = owner.rsplit('.').next().unwrap_or(owner);
                return Ok(Value::string(format!("{owner_qual}.{method}")));
            }
            return Ok(Value::string(metadata.python_qualname()));
        }
        if name == "__objclass__"
            && let Some(owner) = slot_parts
                .or(method_parts)
                .map(|(o, _)| o)
                .or_else(|| metadata.owner())
            && let Some(class) = resolve_builtin_owner_class(owner)
        {
            return Ok(Value::py_class(class));
        }
        // A C type's `__new__` is its `tp_new` wrapper: a builtin bound to the
        // type (`int.__new__.__self__ is int`), which `inspect` strips like
        // any bound `$type` argument.
        if name == "__self__"
            && let Some((owner, "__new__")) = func_name.rsplit_once('.')
            && let Some(class) = resolve_builtin_owner_class(owner)
        {
            return Ok(Value::py_class(class));
        }
        if name == "__self__"
            && !is_slot_wrapper
            && !is_method_desc
            && !is_legacy_type_token
            && metadata.kind == crate::builtin_registry::BuiltinCallableKind::ModuleFunction
            && let Some(module_name) = metadata.python_module()
        {
            return self.load_module(module_name);
        }
        if name == "__get__" && (is_slot_wrapper || is_method_desc) {
            return Ok(pyrust_builtins::bound_method::bound_method(
                "__get__",
                target.clone(),
            ));
        }
        if name == "__reduce__" && (is_slot_wrapper || is_method_desc) {
            let desc = if is_slot_wrapper {
                "wrapper_descriptor.__reduce__"
            } else {
                "method_descriptor.__reduce__"
            };
            return Ok(pyrust_builtins::bound_method::bound_method_for_descriptor(
                "__reduce__",
                target.clone(),
                desc,
            ));
        }
        if name == "__module__" {
            if is_slot_wrapper {
                return Err(pyrust_core::py_err!(
                    "AttributeError",
                    "'wrapper_descriptor' object has no attribute '__module__'"
                ));
            }
            if is_method_desc
                || metadata.kind == crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
            {
                return Err(pyrust_core::py_err!(
                    "AttributeError",
                    "'method_descriptor' object has no attribute '__module__'"
                ));
            }
            let function = target
                .as_function_rc()
                .expect("BuiltinFunction must carry Rc<UserFunction>");
            return Ok(function.module_value_with_default(metadata.python_module()));
        }
        if name == "__doc__"
            && let Some(doc) = registered_doc(func_name)
        {
            return Ok(doc.map_or_else(Value::none, Value::string));
        }
        if name == "__call__" && !is_legacy_type_token {
            // Issue #2550: builtin functions (`len`, `print`) and method
            // descriptors (`str.upper`) are callable, so CPython exposes
            // `len.__call__ == <method-wrapper '__call__' of
            // builtin_function_or_method object at 0x...>` (and
            // `... of method_descriptor object ...` for the dotted form),
            // with `hasattr(len, '__call__') is True`.  Surface a wrapper
            // bound to the builtin; calling it re-dispatches onto the
            // builtin (so `len.__call__([1,2,3]) == 3`).  The `generator`
            // / `str` / `property` type-token names are excluded — they
            // are handled as type objects below, not as plain builtins.
            let owner = if is_slot_wrapper {
                "wrapper_descriptor"
            } else if is_method_desc
                || metadata.kind == crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
            {
                "method_descriptor"
            } else {
                "builtin_function_or_method"
            };
            return Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                target.clone(),
                owner,
            ));
        }
        if func_name == "module" && name == "__doc__" {
            // CPython 3.12 `types.ModuleType.__doc__` / `type(math).__doc__`
            // (issue #2971).
            return Ok(Value::string(
                "Create a module object.\n\nThe name must be a string; the optional doc argument can have any type.",
            ));
        }
        if func_name == "generator" {
            // Issue #1413: type(gen).__iter__ and type(gen).__next__.
            // CPython exposes these as slot wrappers on the generator
            // type.  Return unbound BuiltinFunction descriptors so that
            // hasattr(type(gen), '__iter__') is True and calling
            // type(gen).__iter__(g) works via call_function_expanded.
            match name {
                "__iter__" => return Ok(Value::builtin_function("generator.__iter__")),
                "__next__" => return Ok(Value::builtin_function("generator.__next__")),
                "send" => return Ok(Value::builtin_function("generator.send")),
                "close" => return Ok(Value::builtin_function("generator.close")),
                "throw" => return Ok(Value::builtin_function("generator.throw")),
                _ => {}
            }
        }
        if let Some(value) = crate::builtin_registry::native_callable_attr(func_name, name) {
            return Ok(value);
        }
        // CPython's C callables (and the builtin types PyRust spells as
        // callables, like `property`) expose their Argument Clinic signature,
        // `None` when they have none (#3796); a callable CPython implements in
        // Python has no table row, and `None` is the answer for those too.
        if name == "__text_signature__" {
            return Ok(text_signature_value(
                pyrust_builtins::text_signature::for_key(func_name).flatten(),
            ));
        }
        if func_name == "str" {
            match name {
                "lower" => Ok(Value::builtin_function("str.lower")),
                "upper" => Ok(Value::builtin_function("str.upper")),
                "strip" => Ok(Value::builtin_function("str.strip")),
                "lstrip" => Ok(Value::builtin_function("str.lstrip")),
                "rstrip" => Ok(Value::builtin_function("str.rstrip")),
                "capitalize" => Ok(Value::builtin_function("str.capitalize")),
                "split" => Ok(Value::builtin_function("str.split")),
                "join" => Ok(Value::builtin_function("str.join")),
                "replace" => Ok(Value::builtin_function("str.replace")),
                "find" => Ok(Value::builtin_function("str.find")),
                "rfind" => Ok(Value::builtin_function("str.rfind")),
                "index" => Ok(Value::builtin_function("str.index")),
                "rindex" => Ok(Value::builtin_function("str.rindex")),
                "count" => Ok(Value::builtin_function("str.count")),
                "startswith" => Ok(Value::builtin_function("str.startswith")),
                "endswith" => Ok(Value::builtin_function("str.endswith")),
                "format" => Ok(Value::builtin_function("str.format")),
                "format_map" => Ok(Value::builtin_function("str.format_map")),
                "isdigit" => Ok(Value::builtin_function("str.isdigit")),
                "isalpha" => Ok(Value::builtin_function("str.isalpha")),
                "isalnum" => Ok(Value::builtin_function("str.isalnum")),
                "isspace" => Ok(Value::builtin_function("str.isspace")),
                _ => Err(pyrust_core::py_err!(
                    "AttributeError",
                    "type object 'str' has no attribute '{name}'"
                )),
            }
        } else if func_name == "property" && matches!(name, "__get__" | "__set__" | "__delete__") {
            // Issue #1835: legacy `BuiltinFunction("property")` type-token
            // compatibility fallback (`property` itself is now a real PyClass
            // via `BuiltinTypeClass::Property`) — exposes the descriptor
            // protocol so `hasattr(property, "__get__")` is True like CPython.
            // The wrapper is bound to an empty property; this serves
            // introspection (`hasattr`/`getattr`) — calling it unbound from
            // the type object is not a supported path.
            use pyrust_builtins::property::PropertyMethodKind as K;
            let kind = match name {
                "__get__" => K::Get,
                "__set__" => K::Set,
                _ => K::Delete,
            };
            let empty =
                pyrust_builtins::property::property(Value::none(), Value::none(), Value::none());
            Ok(pyrust_builtins::property::property_method(empty, kind))
        } else if is_legacy_type_token {
            Err(pyrust_core::py_err!(
                "AttributeError",
                "type object '{}' has no attribute '{name}'",
                func_name
            ))
        } else {
            let obj_type = if is_slot_wrapper {
                "wrapper_descriptor"
            } else if is_method_desc
                || metadata.kind == crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
            {
                "method_descriptor"
            } else {
                "builtin_function_or_method"
            };
            Err(PyError::attribute_error(
                format!("'{obj_type}' object has no attribute '{name}'"),
                Some(name.to_string()),
                Some(target.clone()),
            ))
        }
    }

    pub(super) fn get_builtin_object_attribute(
        &mut self,
        target: &Value,
        name: &str,
    ) -> Result<Value> {
        if let Some(class) = crate::interpreter::primitive_class_for_value(target)
            && let Some(descriptor) = lookup_class_attr(&class, name)
            && let Some(bound) = bind_class_level_method_wrapper(&descriptor, &class)?
        {
            return Ok(bound);
        }
        if let Some(value) = self.method_wrapper_any_attribute(target, name)? {
            return Ok(value);
        }

        // Builtin bound methods (BuiltinObject with BoundMethodState):
        // expose __name__, __qualname__, __self__, __module__, __doc__
        // to match CPython's builtin_function_or_method attributes.
        //
        // Kept in its own arm so the as_bound_method check is only
        // reached for BuiltinObject values — not for List/Dict/Set/etc.
        // (which previously fell through to _ and paid the check cost
        // on every method lookup like lst.append).
        if let Some((method_name, receiver)) =
            pyrust_builtins::bound_method::as_bound_method(target)
        {
            let is_wrapper = pyrust_builtins::bound_method::is_method_wrapper(target);
            if name == "__text_signature__"
                && let Some(signature) = native_method_text_signature(&receiver, &method_name)
            {
                return Ok(text_signature_value(signature));
            }
            match name {
                "__name__" => return Ok(Value::string(method_name.as_str())),
                "__qualname__" => {
                    let type_name = pyrust_core::builtin_type_name(&receiver);
                    return Ok(Value::string(format!("{type_name}.{method_name}")));
                }
                "__self__" => return Ok(receiver),
                "__objclass__" if is_wrapper => {
                    if let Some(desc) = pyrust_builtins::bound_method::target_descriptor(target)
                        && let Some((owner, _)) = desc.rsplit_once('.')
                        && let Some(cls) = resolve_builtin_owner_class(owner)
                    {
                        return Ok(Value::py_class(cls));
                    }
                    return Ok(crate::interpreter::value_class(&receiver));
                }
                "__module__" if !is_wrapper => {
                    return Ok(pyrust_builtins::bound_method::module_value(target)
                        .expect("captured bound method must carry module state"));
                }
                "__module__" => {
                    return Err(pyrust_core::py_err!(
                        "AttributeError",
                        "'method-wrapper' object has no attribute '__module__'"
                    ));
                }
                "__doc__" => {
                    if let Some(desc) = pyrust_builtins::bound_method::target_descriptor(target)
                        && let Some(doc) = registered_doc(desc)
                    {
                        return Ok(doc.map_or_else(Value::none, Value::string));
                    }
                    if let Some(doc) = native_bound_method_doc(&method_name, &receiver) {
                        return Ok(Value::string(doc));
                    }
                    if let Some(doc) = native_method_doc(&receiver, &method_name) {
                        return Ok(doc.map_or_else(Value::none, Value::string));
                    }
                    return Ok(Value::none());
                }
                "__call__" => {
                    // Issue #2550: a builtin bound method (`[].append`) is
                    // callable; CPython's `l.append.__call__` is a
                    // `builtin_function_or_method object` method-wrapper.
                    // Re-dispatches onto the bound method.
                    return Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                        target.clone(),
                        "builtin_function_or_method",
                    ));
                }
                _ => {
                    // A method object forwards other attributes to its
                    // function: expose the attributes a native module stored
                    // on its own function object (`obj.__repr__.__wrapped__`
                    // of a `dataclasses`-generated `__repr__`).
                    if let ValueKind::PyInstance(instance) = receiver.kind() {
                        let class = Rc::clone(&instance.borrow().class);
                        if let Some(function) = lookup_class_attr(&class, &method_name)
                            && let Some(rc) = function.as_function_rc()
                            && let Some(attrs) = rc.attrs.borrow().as_ref().map(Rc::clone)
                            && let Some(value) = attrs.borrow().as_dict().and_then(|dict| {
                                dict.get(&crate::value::PyKey::str_from(name)).cloned()
                            })
                        {
                            return Ok(value);
                        }
                    }
                }
            }
        }
        if name == "__doc__"
            && let Some(native_call) =
                pyrust_builtins::native_builtin_callable::as_native_static_builtin(target)
            && let ValueKind::BuiltinFunction(registry_key) = native_call.wrapped.kind()
            && let Some(doc) = registered_doc(registry_key)
        {
            return Ok(doc.map_or_else(Value::none, Value::string));
        }
        if name == "__doc__"
            && let Some(doc) = pyrust_builtins::classmethod::with_class_method_any(target, |cm| {
                let ValueKind::BuiltinFunction(registry_key) = cm.wrapped.kind() else {
                    return None;
                };
                registered_doc(registry_key)
            })
            .flatten()
        {
            return Ok(doc.map_or_else(Value::none, Value::string));
        }
        if name == "__doc__"
            && let Some((wrapped, _)) = pyrust_builtins::classmethod::as_class_bound_any(target)
        {
            return self.get_attr(&wrapped, "__doc__");
        }
        if name == "__doc__"
            && let Some((owning_class, method, callable)) =
                pyrust_builtins::unbound_method_descriptor::as_unbound_method_descriptor(target)
        {
            if let Ok(doc) = self.get_attr(&callable, "__doc__")
                && !doc.is_none()
            {
                return Ok(doc);
            }
            if let ValueKind::PyClass(class) = owning_class.kind() {
                let (mod_name, qualname, short_name) = {
                    let borrowed = class.borrow();
                    let mod_name = borrowed
                        .attrs
                        .get("__module__")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    (mod_name, borrowed.qualname.clone(), borrowed.name.clone())
                };
                if let Some(mod_name) = mod_name
                    && let Some(doc) = crate::stdlib_doc::lookup_class_attr(
                        &mod_name,
                        &qualname,
                        &short_name,
                        &method,
                    )
                {
                    return Ok(Value::string(doc));
                }
            }
            return Ok(Value::none());
        }
        if name == "__doc__"
            && let Some((fn_name, _)) =
                pyrust_builtins::super_bound_builtin::as_super_bound_builtin(target)
            && let Some(doc) = registered_doc(&fn_name)
        {
            return Ok(doc.map_or_else(Value::none, Value::string));
        }
        if name == "__text_signature__"
            && let Some(native_call) =
                pyrust_builtins::native_builtin_callable::as_native_static_builtin(target)
        {
            if let Some(intrinsic) = native_call.intrinsic {
                return Ok(text_signature_value(intrinsic.text_signature()));
            }
            // A wrapper over a registered builtin (`dict.fromkeys`,
            // `str.maketrans`, `functools.cmp_to_key`) shares its signature.
            if let ValueKind::BuiltinFunction(registry_key) = native_call.wrapped.kind()
                && let Some(signature) = registered_text_signature(registry_key)
            {
                return Ok(signature);
            }
            return Ok(Value::none());
        }
        // A module-level native callable is bound to its module, like every
        // builtin function (`operator.index.__self__` is `_operator`).
        if name == "__self__"
            && let Some(module_name) =
                pyrust_builtins::native_builtin_callable::presented_module_name(target)
        {
            return self.load_module(&module_name);
        }
        if name == "__call__"
            && pyrust_builtins::native_builtin_callable::as_native_static_builtin(target).is_some()
        {
            return Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                target.clone(),
                "builtin_function_or_method",
            ));
        }
        // Non-bound-method BuiltinObjects (GenericAlias, frozenset,
        // dict views, file, enumerate, zip, reversed, chain,
        // cached_property, …) also reach this arm.
        // First probe the type's custom `getattr` (e.g. GenericAlias
        // exposes `__origin__` and `__args__` this way), then fall
        // back to builtin method lookup.
        if let ValueKind::BuiltinObject { ops, state } = target.kind() {
            if name == "__objclass__"
                && let Some(callable) =
                    pyrust_builtins::type_call_wrapper::as_type_call_wrapper(target)
            {
                return Ok(crate::interpreter::value_class(&callable));
            }
            if let Some(val) = ops.getattr(state, name) {
                // Lazily resolve `__doc__` for native stdlib field descriptors
                // (such as `structseq` `member_descriptor`s on `os.stat_result`,
                // `time.struct_time`, `threading.ExceptHookArgs`, `_lsprof.*`)
                // when the descriptor does not carry an inline docstring (#4056).
                if name == "__doc__"
                    && val.is_none()
                    && let Some(info) =
                        pyrust_builtins::native_field_descriptor::as_native_field_descriptor(target)
                    && let Some(owner) =
                        pyrust_builtins::native_field_descriptor::native_field_owner_class(target)
                {
                    let (mod_name, qualname, short_name) = {
                        let borrowed = owner.borrow();
                        let mod_name = borrowed
                            .attrs
                            .get("__module__")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        (mod_name, borrowed.qualname.clone(), borrowed.name.clone())
                    };
                    if let Some(mod_name) = mod_name
                        && let Some(doc) = crate::stdlib_doc::lookup_class_attr(
                            &mod_name,
                            &qualname,
                            &short_name,
                            info.attr_name,
                        )
                    {
                        return Ok(Value::string(doc));
                    }
                }
                return Ok(val);
            }
            // Issue #2550: a `__call__` method-wrapper is itself
            // callable, so CPython exposes `f.__call__.__call__ ==
            // <method-wrapper '__call__' of method-wrapper object at
            // 0x...>` (and `hasattr(f.__call__, '__call__') is True`),
            // with calling it re-dispatching onto the underlying
            // callable.  Surface another wrapper bound to this one.
            if name == "__call__"
                && pyrust_builtins::type_call_wrapper::is_type_call_wrapper(target)
            {
                return Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                    target.clone(),
                    "method-wrapper",
                ));
            }
            // `__slots__` member_descriptor exposes its descriptor
            // protocol as bound methods (`S.x.__get__`, …), issue #2084.
            if pyrust_builtins::member_descriptor::is_member_descriptor(target) {
                if matches!(name, "__get__" | "__set__" | "__delete__") {
                    return Ok(pyrust_builtins::bound_method::bound_method(
                        name,
                        target.clone(),
                    ));
                }
                if name == "__reduce__" {
                    return Ok(pyrust_builtins::bound_method::bound_method_for_descriptor(
                        "__reduce__",
                        target.clone(),
                        "member_descriptor.__reduce__",
                    ));
                }
            }
            if pyrust_builtins::native_field_descriptor::as_native_field_descriptor(target)
                .is_some_and(|info| {
                    info.kind == pyrust_builtins::native_field_descriptor::NativeFieldKind::Member
                })
                && name == "__reduce__"
            {
                return Ok(pyrust_builtins::bound_method::bound_method_for_descriptor(
                    "__reduce__",
                    target.clone(),
                    "member_descriptor.__reduce__",
                ));
            }
            // Numeric getset descriptors (`int.real`, `float.imag`, …) expose
            // `__objclass__` and descriptor protocol methods (`__get__` /
            // `__set__` / `__delete__`), issue #3881.
            if let Some((_, class_name)) =
                pyrust_builtins::numeric_attrs_descriptor::as_getset_descriptor(target)
            {
                if name == "__objclass__"
                    && let Some(cls) = resolve_builtin_owner_class(class_name)
                {
                    return Ok(Value::py_class(cls));
                }
                if matches!(name, "__get__" | "__set__" | "__delete__") {
                    return Ok(pyrust_builtins::bound_method::bound_method(
                        name,
                        target.clone(),
                    ));
                }
            }
            if pyrust_builtins::unbound_method_descriptor::as_unbound_method_descriptor(target)
                .is_some()
                || pyrust_builtins::numeric_attrs_descriptor::as_method_descriptor(target).is_some()
            {
                if let Some((attr, class_name)) =
                    pyrust_builtins::numeric_attrs_descriptor::as_method_descriptor(target)
                {
                    match name {
                        "__name__" => return Ok(Value::string(attr)),
                        "__qualname__" => return Ok(Value::string(format!("{class_name}.{attr}"))),
                        "__objclass__" => {
                            if let Some(cls) = resolve_builtin_owner_class(class_name) {
                                return Ok(Value::py_class(cls));
                            }
                        }
                        "__doc__" => {
                            let doc = pyrust_builtins::builtin_doc::method(class_name, attr)
                                .flatten()
                                .map_or_else(Value::none, Value::string);
                            return Ok(doc);
                        }
                        "__text_signature__" => {
                            let sig = pyrust_builtins::text_signature::method(class_name, attr)
                                .flatten()
                                .map_or_else(Value::none, Value::string);
                            return Ok(sig);
                        }
                        _ => {}
                    }
                }
                match name {
                    "__get__" => {
                        return Ok(pyrust_builtins::bound_method::bound_method_for_descriptor(
                            "__get__",
                            target.clone(),
                            "method_descriptor.__get__",
                        ));
                    }
                    "__call__" => {
                        return Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                            target.clone(),
                            "method_descriptor",
                        ));
                    }
                    "__reduce__" => {
                        return Ok(pyrust_builtins::bound_method::bound_method_for_descriptor(
                            "__reduce__",
                            target.clone(),
                            "method_descriptor.__reduce__",
                        ));
                    }
                    _ => {}
                }
            }
            if pyrust_builtins::classmethod::is_native_class_method_descriptor(target)
                && name == "__call__"
            {
                return Ok(pyrust_builtins::bound_method::bound_method_for_descriptor(
                    "__call__",
                    target.clone(),
                    "classmethod_descriptor.__call__",
                ));
            }
            if let Some(method) =
                pyrust_builtins::numeric_attrs_descriptor::dict_view_mapping_descriptor_method(
                    target, name,
                )
            {
                return Ok(pyrust_builtins::bound_method::bound_method(
                    method.name(),
                    target.clone(),
                ));
            }
            // Issue #3753: the class-level methods of both union spellings
            // (`types.UnionType.__or__`, `_UnionGenericAlias.copy_with`, …)
            // bind to the union value before any origin forwarding.
            if let Some(method) = union_class_method(target, name) {
                return Ok(method);
            }
            // Issue #2133 / #3881: a `GenericAlias` (`list[int]`) keeps its own
            // reserved protocol attributes (`__origin__`, `__args__`,
            // `__unpacked__`, `__parameters__`, `__typing_unpacked_tuple_args__`
            // via `ops.getattr`; `__reduce__`, `__mro_entries__`, etc. here)
            // and proxies everything else to `__origin__`.
            if pyrust_builtins::generic_alias::is_generic_alias(target) {
                if name == "__reduce__" {
                    return Ok(pyrust_builtins::bound_method::bound_method_for_descriptor(
                        "__reduce__",
                        target.clone(),
                        "types.GenericAlias.__reduce__",
                    ));
                }
                if !matches!(
                    name,
                    "__class__"
                        | "__mro_entries__"
                        | "__reduce__"
                        | "__reduce_ex__"
                        | "__copy__"
                        | "__deepcopy__"
                ) && let Some(origin) = ops.getattr(state, "__origin__")
                {
                    return self.get_attr(&origin, name);
                }
            }
        }
        if builtin_has_method(target, name) {
            return Ok(pyrust_builtins::bound_method::bound_method(
                name,
                target.clone(),
            ));
        }
        // Issue #2151: BuiltinObject primitives (frozenset, bytearray,
        // mappingproxy) inherit `object`'s dunders (`__eq__`, `__str__`,
        // `__hash__`, …) via their primitive class, the same as the
        // scalar/container `_` arm below.  Without this fall-through
        // `hasattr(frozenset(), '__eq__')` was False while
        // `dir(frozenset())` listed it.
        if let Some(cls) = crate::interpreter::primitive_class_for_value(target)
            && let Some(val) = lookup_class_attr(&cls, name)
        {
            return Ok(val);
        }
        let type_name = if pyrust_builtins::bound_method::is_method_wrapper(target) {
            std::borrow::Cow::Borrowed("method-wrapper")
        } else {
            pyrust_core::builtin_type_name(target)
        };
        Err(PyError::attribute_error(
            format!("'{type_name}' object has no attribute '{name}'"),
            Some(name.to_string()),
            Some(target.clone()),
        ))
    }

    pub(super) fn get_builtin_value_attribute(
        &mut self,
        target: &Value,
        name: &str,
    ) -> Result<Value> {
        if let Some(value) = pyrust_builtins::numeric_attrs_descriptor::complex_attr(target, name)
            .or_else(|| pyrust_builtins::numeric_attrs_descriptor::numeric_tower_attr(target, name))
            .or_else(|| pyrust_builtins::numeric_attrs_descriptor::range_attr(target, name))
        {
            return Ok(value);
        }
        // Ordinary native instance methods are immutable table entries. Probe
        // their typed inventory before walking the primitive class MRO: the
        // latter is needed only for explicitly installed classmethod/
        // staticmethod descriptors and inherited object attributes.
        if builtin_has_method(target, name) {
            return Ok(pyrust_builtins::bound_method::bound_method(
                name,
                target.clone(),
            ));
        }
        if let Some(class) = crate::interpreter::primitive_class_for_value(target)
            && let Some(descriptor) = lookup_class_attr(&class, name)
            && let Some(bound) = bind_class_level_method_wrapper(&descriptor, &class)?
        {
            return Ok(bound);
        }
        if name == "__hash__"
            && is_unhashable_builtin_type_name(&pyrust_core::builtin_type_name(target))
        {
            return Ok(Value::none());
        }
        if let Some(class) = crate::interpreter::primitive_class_for_value(target)
            && let Some(value) = lookup_class_attr(&class, name)
        {
            return Ok(value);
        }
        let type_name = if pyrust_builtins::bound_method::is_method_wrapper(target) {
            std::borrow::Cow::Borrowed("method-wrapper")
        } else {
            pyrust_core::builtin_type_name(target)
        };
        Err(PyError::attribute_error(
            format!("'{type_name}' object has no attribute '{name}'"),
            Some(name.to_string()),
            Some(target.clone()),
        ))
    }
}
/// Returns `true` if `name` is a built-in method on `target`'s type.
/// Used by `get_attr` to produce `BuiltinBoundMethod` values.
pub(super) fn builtin_has_method(target: &Value, name: &str) -> bool {
    // Issue #1909: container/sequence protocol dunders (`__len__`,
    // `__getitem__`, `__contains__`, `__add__`, …) are advertised by
    // `dir`/`hasattr` and resolvable as bound method-wrappers.  Gated on the
    // `__` prefix so the common method-name lookup (`lst.append`, `s.upper`)
    // pays only a cheap byte comparison before the per-type table below.
    if name.starts_with("__") {
        let type_name = pyrust_core::builtin_layout_type_name(target);
        if is_protocol_dunder(&type_name, name) {
            return true;
        }
        // Issue #2151: object-protocol methods every built-in data value
        // inherits from `object` (`__sizeof__`/`__dir__`/`__reduce__`/
        // `__reduce_ex__`), plus `None.__bool__`.  Resolved as bound
        // method-wrappers so `(5).__sizeof__()` / `None.__bool__()` work;
        // dispatched in `bound_method_dispatch_inner`.  Gated to built-in
        // data values so function/class/bound-method attribute access is
        // untouched.
        if crate::interpreter::primitive_class_for_value(target).is_some()
            && is_object_protocol_method(target, name)
        {
            return true;
        }
        // Issue #2191: `(5).__format__(spec)` / `"hi".__format__(spec)` etc. must
        // route through the real format machinery (same result as
        // `format(self, spec)`).  Expose `__format__` as a bound method-wrapper
        // on every built-in data value so the dispatch lands in
        // `bound_method_dispatch_inner` (which delegates to `apply_format_spec`)
        // rather than the unbound `object.__format__` class-attr that drops
        // `self` and returns the spec verbatim.
        if name == "__format__" && crate::interpreter::primitive_class_for_value(target).is_some() {
            return true;
        }
    }
    match target.kind() {
        // bool is a subclass of int; hasattr(True, "bit_length") must return True.
        ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_) => {
            pyrust_builtins::int::has_method(name)
        }
        ValueKind::Float(_) => pyrust_builtins::float::has_method(name),
        ValueKind::Complex(_, _) => pyrust_builtins::complex::has_method(name),
        ValueKind::Bytes(_) => pyrust_builtins::bytes::has_method(name),
        ValueKind::Str(_) => pyrust_builtins::string::has_method(name),
        ValueKind::List(_) => pyrust_builtins::list::has_method(name),
        ValueKind::Tuple(_) => pyrust_builtins::tuple::has_method(name),
        ValueKind::Dict(_) => pyrust_builtins::dict::has_method(name),
        ValueKind::Set(_) => pyrust_builtins::set::has_method(name),
        ValueKind::Range { .. } | ValueKind::BigRange { .. } => {
            matches!(name, "__iter__" | "__len__" | "count" | "index")
        }
        ValueKind::BuiltinObject { ops, .. } => ops.has_method(name),
        _ => false,
    }
}
