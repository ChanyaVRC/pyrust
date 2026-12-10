// Class-object attribute semantics.
impl Interpreter {
    /// `Cls.name` attribute access (the `ValueKind::PyClass` arm of
    /// `get_attr`).  Handles `__name__`/`__qualname__`/`__mro__`/`__bases__`,
    /// MRO attribute lookup, classmethod/staticmethod binding, metaclass
    /// descriptors, and the AttributeError fallback.
    fn get_attr_class(&mut self, class: Rc<RefCell<PyClass>>, name: &str) -> Result<Value> {
        if name == "__name__" {
            let borrowed = class.borrow();
            return Ok(borrowed
                .name_attr
                .clone()
                .unwrap_or_else(|| Value::string(borrowed.name.clone())));
        }
        if name == "__qualname__" {
            // __qualname__ is a type-level descriptor on `type` in CPython,
            // not stored in the class attrs dict.  Intercept here so that
            // C.__qualname__ works without polluting vars(C) (issue #553).
            return Ok(Value::string(class.borrow().qualname.clone()));
        }
        if name == "__dict__" {
            // Return a live mappingproxy wrapping the class's attrs dict —
            // matching CPython 3.12's `type.__dict__` descriptor, which
            // returns `types.MappingProxyType`.  Reads see the current
            // attrs (live reference); mutation raises TypeError (issue #726).
            return Ok(pyrust_builtins::mapping_proxy::mapping_proxy(Rc::clone(
                &class,
            )));
        }
        if name == "__bases__" {
            // `__bases__` reports all immediate parents in declaration
            // order.  If no explicit base was given, CPython reports
            // `(object,)` — except for `object` itself, which has no bases
            // and reports `()` (issue #1969).
            if Rc::ptr_eq(&class, &object_class_singleton()) {
                return Ok(Value::tuple(Vec::new()));
            }
            let (base, extra_bases) = {
                let borrowed = class.borrow();
                (borrowed.base.clone(), borrowed.extra_bases.clone())
            };
            let mut items: Vec<Value> = Vec::new();
            match base {
                None => items.push(Value::py_class(object_class_singleton())),
                Some(b) => {
                    items.push(Value::py_class(b));
                    for eb in extra_bases {
                        items.push(Value::py_class(eb));
                    }
                }
            }
            return Ok(Value::tuple(items));
        }
        if name == "__base__" {
            // `__base__` is the single primary base used for instance layout.
            // For typical single/multiple inheritance this is `bases[0]`.
            // `object` itself has no base and reports `None` (issue #1969).
            if Rc::ptr_eq(&class, &object_class_singleton()) {
                return Ok(Value::none());
            }
            let base = class.borrow().base.clone();
            return Ok(match base {
                Some(b) => Value::py_class(b),
                None => Value::py_class(object_class_singleton()),
            });
        }
        if name == "__mro__" {
            return Ok(Value::tuple(class_mro_items(&class)?));
        }
        if matches!(
            name,
            "__basicsize__" | "__itemsize__" | "__flags__" | "__weakrefoffset__" | "__dictoffset__"
        ) {
            return Ok(type_layout_int(&class, name));
        }
        let is_type_singleton = Rc::ptr_eq(&class, &type_class_singleton());
        if name == "__type_params__" {
            if is_type_singleton
                && let Some(desc) = class.borrow().attrs.get("__type_params__").cloned()
            {
                return Ok(desc);
            }
            return Ok(class
                .borrow()
                .attrs
                .get("__type_params__")
                .cloned()
                .filter(|v| {
                    !pyrust_builtins::native_field_descriptor::is_native_field_descriptor(v)
                })
                .unwrap_or_else(|| Value::tuple(Vec::new())));
        }
        if name == "__abstractmethods__" {
            if let Some(stored) = class.borrow().attrs.get("__abstractmethods__").cloned()
                && !pyrust_builtins::native_field_descriptor::is_native_field_descriptor(&stored)
            {
                return Ok(stored);
            }
            return Err(pyrust_core::py_err!(
                "AttributeError",
                "__abstractmethods__"
            ));
        }
        if name == "mro" && !is_type_singleton {
            return Ok(pyrust_builtins::bound_method::bound_method(
                "mro",
                Value::py_class(Rc::clone(&class)),
            ));
        }
        if name == "__subclasses__" && !is_type_singleton {
            return Ok(pyrust_builtins::bound_method::bound_method(
                "__subclasses__",
                Value::py_class(Rc::clone(&class)),
            ));
        }
        if name == "__annotations__" {
            // `type.__annotations__` in CPython is a data descriptor on
            // `type` itself.  On heap/user classes, first access synthesises an
            // empty dict, writes it back into the class's own `__dict__`, and
            // returns that same dict (issue #737).  On immutable built-in types
            // (`type`, `int`, `function`, …) without explicit `__annotations__`,
            // CPython raises `AttributeError`.
            if let Some(stored) = class.borrow().attrs.get("__annotations__").cloned()
                && !pyrust_builtins::native_field_descriptor::is_native_field_descriptor(&stored)
            {
                return Ok(stored);
            }
            if is_type_singleton || class_has_builtin_type_metadata(&class) {
                let class_name = class.borrow().name.clone();
                return Err(PyError::attribute_error(
                    format!("type object '{class_name}' has no attribute '__annotations__'"),
                    Some("__annotations__".to_string()),
                    Some(Value::py_class(Rc::clone(&class))),
                ));
            }
            let empty = Value::dict(PyDict::default());
            class
                .borrow_mut()
                .attrs
                .insert("__annotations__".to_string(), empty.clone());
            return Ok(empty);
        }
        if let Some(bound) = bind_builtin_class_special(&class, name) {
            return Ok(bound);
        }
        // A metaclass data descriptor has precedence over the class's own
        // `__module__`.  This must run before the virtual built-in/user-class
        // metadata path below; non-data descriptors still lose to the class
        // value and every other metadata attribute keeps its existing path.
        if name == "__module__"
            && let Some(meta_val) = metaclass_dunder(&class, name)
            && is_data_descriptor_with_get(&meta_val)
        {
            return call_descriptor_get(
                self,
                &meta_val,
                Value::py_class(Rc::clone(&class)),
                Value::py_class(metaclass_of(&class)),
                name,
            );
        }
        // `__module__` and `__doc__` on built-in type objects are virtual
        // attributes supplied by `type`, not entries in the class dictionary.
        // Resolve them before walking the class MRO: collections.abc registers
        // ABCs as `extra_bases` of primitive classes, and an inherited
        // `Hashable.__module__ == "collections.abc"` must never replace
        // `int.__module__ == "builtins"`.
        //
        // Keeping this virtual also preserves CPython's `int.__dict__`
        // surface (`"__module__" not in int.__dict__`).
        if matches!(name, "__module__" | "__doc__") {
            // A native type outside `builtins` may carry explicit metadata in
            // its own class dictionary. `types.GenericAlias` is the current
            // example. Prefer only the concrete class's own value here (not an
            // MRO lookup), so an ABC registered as an extra base still cannot
            // leak its `__module__` into a primitive class.
            // `property.__dict__['__doc__']` is the instance-layout member
            // (issue #3816); like CPython's `type_get_doc` for a static type,
            // the class attribute still reads the type's own docstring.
            if let Some(value) = class.borrow().attrs.get(name).cloned()
                && !pyrust_builtins::native_field_descriptor::is_native_field_descriptor(&value)
            {
                return Ok(value);
            }
            if class_has_builtin_type_metadata(&class) {
                if name == "__module__" {
                    return Ok(Value::string("builtins"));
                }
                let (mod_name, qualname, short_name) = {
                    let borrowed = class.borrow();
                    let mod_name = borrowed
                        .attrs
                        .get("__module__")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    (mod_name, borrowed.qualname.clone(), borrowed.name.clone())
                };
                // Runtime-singleton stdlib types (e.g. `typing.TypeVar`,
                // `typing.ParamSpec`, `typing.TypeAliasType`) carry a
                // non-`builtins` `__module__` and resolve their `__doc__` from
                // the stdlib docstring table (#4056).
                if let Some(mod_name) = mod_name
                    && mod_name != "builtins"
                    && let Some(doc) =
                        crate::stdlib_doc::lookup_class(&mod_name, &qualname, &short_name)
                {
                    return Ok(Value::string(doc));
                }
                // Matches CPython `Objects/typeobject.c::type_doc`: static types
                // with `tp_doc != NULL` return that string; static types with
                // `tp_doc == NULL` (such as `types.GetSetDescriptorType`,
                // `types.BuiltinFunctionType`, ...) expose their class-dict
                // `__doc__` descriptor (`<attribute '__doc__' of '...' objects>`).
                return Ok(match builtin_class_doc(&short_name) {
                    Some(doc) => Value::string(doc),
                    None => class
                        .borrow()
                        .attrs
                        .get("__doc__")
                        .cloned()
                        .unwrap_or_else(Value::none),
                });
            }
            // A class whose namespace never got `__module__` (`type()` or a
            // body deleting it, run under globals without `__name__`, #4039):
            // CPython's `type.__module__` getter raises a bare
            // `AttributeError('__module__')`. Only the plain `type`
            // metaclass is decided here; a custom metaclass keeps the generic
            // lookup, which can still find its own class attribute.
            if name == "__module__"
                && class.borrow().metatype.is_none()
                && crate::interpreter::lookup_class_attr(&class, "__module__").is_none()
            {
                return Err(pyrust_core::py_err!("AttributeError", "__module__"));
            }
            if name == "__doc__" {
                let meta_doc = metaclass_dunder(&class, "__doc__");
                if meta_doc
                    .as_ref()
                    .is_none_or(|meta_val| !is_data_descriptor_with_get(meta_val))
                {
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
                        && let Some(doc) =
                            crate::stdlib_doc::lookup_class(&mod_name, &qualname, &short_name)
                    {
                        return Ok(Value::string(doc));
                    }
                    // CPython never inherits `cls.__doc__` through a class's
                    // base MRO: every type has its own `__doc__` slot (`None`
                    // when unset), falling through only to a custom metaclass.
                    if meta_doc.is_none() {
                        return Ok(Value::none());
                    }
                }
            }
        }
        // Issue #2081: a *data* descriptor on the metaclass shadows a same-named
        // attribute in the class's own dict.  CPython's `type.__getattribute__`
        // resolves `meta_data_descriptor` BEFORE the class MRO; only non-data
        // metaclass attributes (handled further below, #1956/#2078) are shadowed
        // by class-own entries.  Check the metaclass MRO first and, when the
        // attribute found there is a data descriptor (e.g. a `property`), invoke
        // its `__get__(cls, type(cls))`.
        if let Some(meta_val) = metaclass_dunder(&class, name)
            && is_data_descriptor_with_get(&meta_val)
        {
            return call_descriptor_get(
                self,
                &meta_val,
                Value::py_class(Rc::clone(&class)),
                Value::py_class(metaclass_of(&class)),
                name,
            );
        }
        // `type.__text_signature__` is a getset (a data descriptor) on the
        // metatype, so it shadows anything in the class's own MRO (#3796).
        if name == "__text_signature__" {
            return Ok(class_text_signature(&class).map_or_else(Value::none, Value::string));
        }
        // Issue #2291: the unhashable built-in types set `__hash__ = None` on
        // the *type* (CPython: `list.__hash__ is None`).  Accessing
        // `list.__hash__` / `dict.__hash__` / `set.__hash__` /
        // `bytearray.__hash__` therefore yields `None`, and calling it raises
        // `'NoneType' object is not callable`.  Mirror the instance path
        // (`[1].__hash__` → `None`) here for the class attribute, but only when
        // no closer user override exists (an MRO lookup that lands on the
        // inherited `object.__hash__` sentinel) so a subclass that defines its
        // own `__hash__` still resolves to that function.  Issue #2299:
        // `class_hash_inherits_builtin_none` walks the MRO so that a subclass
        // which re-enables hashing (`__hash__ = object.__hash__`) shadows the
        // builtin's implicit `None` and keeps a callable `__hash__`.
        if name == "__hash__"
            && lookup_class_attr(&class, name)
                .as_ref()
                .is_some_and(|value| {
                    crate::interpreter::value_is_canonical_slot(
                        value,
                        crate::interpreter::CanonicalSlot::ObjectHash,
                    )
                })
            && class_hash_inherits_builtin_none(&class)
        {
            return Ok(Value::none());
        }
        // Issue #2276: object-level dunders that a primitive type *overrides* in
        // CPython are attributed to the called type, not `object`
        // (`str.__hash__()` → "... of 'str' object ...", not 'object').  When the
        // MRO lookup below would resolve such a dunder to the inherited
        // `object.__X__` sentinel — i.e. there is no closer user override — we
        // instead return a type-qualified `BuiltinFunction("<type>.__X__")`
        // sentinel.  It is synthesised only for direct `T.__X__` attribute
        // access and is deliberately NOT stored in the class `attrs` (which
        // would shadow the `object.__X__` sentinel that the repr/hash rendering
        // paths key on via `lookup_class_attr`).  The matching dispatch arm in
        // `call_function_expanded` validates the receiver (naming the called
        // type) and delegates to the shared `object.__X__` / formatting
        // machinery.  Ownership verified against python3.12
        // (`[c for c in T.__mro__ if '__X__' in c.__dict__]`).
        // Issue #2433: the six rich-comparison slots join `__hash__`/`__repr__`/
        // `__str__`/`__format__` here — every primitive owns its comparisons in
        // CPython, so `list.__eq__` must read `'list'`, not the inherited
        // `object.__eq__`.
        if matches!(
            name,
            "__hash__"
                | "__repr__"
                | "__str__"
                | "__format__"
                | "__eq__"
                | "__ne__"
                | "__lt__"
                | "__le__"
                | "__gt__"
                | "__ge__"
        ) && let Some(qualified) = primitive_owned_object_dunder(&class, name)
            && let Some(slot) = crate::interpreter::CanonicalSlot::object_named(name)
            && lookup_class_attr(&class, name)
                .as_ref()
                .is_some_and(|value| crate::interpreter::value_is_canonical_slot(value, slot))
        {
            return Ok(Value::builtin_function(qualified));
        }
        if let Some(value) = lookup_class_attr(&class, name) {
            if let Some(exported) =
                pyrust_builtins::member_descriptor::export_member_descriptor(&value)
            {
                return Ok(exported);
            }
            // Descriptor protocol for class-level access: if the class
            // attribute is a user-defined descriptor (PyInstance with
            // __get__), call __get__(None, cls) — CPython Data Model
            // §3.3.2.  property is handled by its own match arm (above
            // this ValueKind::PyClass arm) and returns itself on class
            // access, so we only check PyInstance here.
            if let ValueKind::PyInstance(desc_inst) = value.kind() {
                let desc_class = Rc::clone(&desc_inst.borrow().class);
                if lookup_class_attr(&desc_class, "__get__").is_some() {
                    return call_descriptor_get(
                        self,
                        &value,
                        Value::none(),
                        Value::py_class(Rc::clone(&class)),
                        name,
                    );
                }
            }
            // Drop the kind() Ref before the `_ => value` arm
            // may move `value` (#450).
            enum ClassDescTag {
                UserFunction(Rc<UserFunction>),
                ClassMethodAny(pyrust_builtins::classmethod::ClassMethodBindingSpec),
                StaticMethodAny(Value),
                Other,
            }
            let tag = match value.kind() {
                ValueKind::UserFunction(f) => ClassDescTag::UserFunction(Rc::clone(f)),
                _ => {
                    if let Some(w) = pyrust_builtins::classmethod::as_class_method_any(&value) {
                        ClassDescTag::ClassMethodAny(w)
                    } else if let Some(w) =
                        pyrust_builtins::classmethod::as_static_method_any(&value)
                    {
                        ClassDescTag::StaticMethodAny(w)
                    } else {
                        ClassDescTag::Other
                    }
                }
            };
            return Ok(match tag {
                ClassDescTag::UserFunction(f) => match f.kind {
                    UserFunctionKind::ClassMethod => {
                        Value::class_bound_method(Rc::clone(&f), Rc::clone(&class))
                    }
                    UserFunctionKind::StaticMethod => {
                        // CPython __get__ returns the underlying function directly.
                        // Prefer `wrapped_func` to preserve object identity
                        // (`sm.__get__(None, C) is fn` when `sm = staticmethod(fn)`).
                        if let Some(inner) = f.wrapped_func.as_ref() {
                            Value::user_function(Rc::clone(inner))
                        } else {
                            Value::with_function_kind(Rc::clone(&f), UserFunctionKind::Regular)
                        }
                    }
                    // Issue #2479: a non-dunder method *defined on* a builtin
                    // primitive subclass (e.g. `OrderedDict.move_to_end`, a
                    // Python `def` on `OrderedDict`) is a C `method_descriptor`
                    // in CPython, so calling it with an unrelated receiver
                    // (`OrderedDict.move_to_end({1: 2}, 1)`) raises a receiver-
                    // class TypeError.  Wrap it so the call site can enforce.
                    UserFunctionKind::Regular => adapt_builtin_subclass_method(&class, name, value),
                    UserFunctionKind::Builtin(_) => value,
                },
                // The descriptor owns the binding rule. Builtin registry
                // functions become an implicit-class adapter without teaching
                // generic attribute lookup their concrete Python names.
                ClassDescTag::ClassMethodAny(w) => {
                    pyrust_builtins::classmethod::bind_wrapped_class_method(w, Rc::clone(&class))?
                }
                // staticmethod(non_fn): returns the wrapped value directly,
                // matching CPython (`C.s` where `s = staticmethod(42)` → 42).
                ClassDescTag::StaticMethodAny(w) => w,
                // Issue #2479: an inherited primitive method sentinel
                // (e.g. `OrderedDict.clear` → `BuiltinFunction("dict.clear")`)
                // accessed on a proper subclass must reject an unrelated
                // receiver. Classmethods never reach this arm: their owner
                // installs an explicit descriptor wrapper.
                ClassDescTag::Other => adapt_builtin_subclass_method(&class, name, value),
            });
        }
        // Issue #1956/#1960: on a miss in `cls`'s own MRO, consult the
        // metaclass's MRO for the attribute, mirroring CPython's
        // `type.__getattribute__` (which looks up `name` on `type(cls)` after
        // the class's own dict).  This lets a metaclass method or attribute
        // (e.g. a `_instances` cache used by a singleton `__call__`) be reached
        // via `cls.attr`.  `metaclass_dunder` resolves user-defined attributes
        // on the metaclass MRO, returning `None` for ordinary classes.
        if name != "__getattr__"
            && let Some(meta_val) = metaclass_dunder(&class, name)
        {
            if let ValueKind::UserFunction(f) = meta_val.kind() {
                // A metaclass method accessed via `cls.method` binds `cls`
                // as the receiver (cls is an "instance" of the metaclass),
                // so the dispatch prepends `cls` as the method's first arg.
                return Ok(match f.kind {
                    UserFunctionKind::ClassMethod => {
                        // A classmethod on the metaclass receives the
                        // metaclass itself as `cls`.
                        Value::class_bound_method(Rc::clone(f), metaclass_of(&class))
                    }
                    UserFunctionKind::StaticMethod => {
                        if let Some(inner) = f.wrapped_func.as_ref() {
                            Value::user_function(Rc::clone(inner))
                        } else {
                            Value::with_function_kind(Rc::clone(f), UserFunctionKind::Regular)
                        }
                    }
                    _ => Value::class_bound_method(Rc::clone(f), Rc::clone(&class)),
                });
            }
            if let ValueKind::BuiltinFunction(fn_name) = meta_val.kind()
                && builtin_callable_metadata(fn_name).kind
                    == crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
            {
                return Ok(pyrust_builtins::super_bound_builtin::super_bound_builtin(
                    fn_name.to_string(),
                    Value::py_class(Rc::clone(&class)),
                ));
            }
            return Ok(meta_val);
        }
        // Issue #1960: on an MRO miss, fall back to the metaclass's
        // `__getattr__` (CPython's `type.__getattribute__` ends by invoking
        // `type(cls).__getattr__(cls, name)` if the metaclass defines one).
        // `metaclass_dunder` returns `Some` only for a user override, so
        // ordinary classes keep raising `AttributeError` directly.
        if let Some(getattr_val) = metaclass_dunder(&class, "__getattr__")
            && matches!(
                getattr_val.kind(),
                ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_)
            )
        {
            return invoke_class_method(
                self,
                getattr_val,
                Value::py_class(Rc::clone(&class)),
                &[ExpandedCallArg {
                    name: None,
                    value: Value::string(name),
                }],
            );
        }
        // Issue #2096: every class is callable (to construct instances) via the
        // built-in `type` metaclass slot `type.__call__`.  When a class defines
        // no `__call__` of its own (so the MRO lookup above missed) and its
        // metaclass is the built-in `type` (so the user-metaclass fallback also
        // missed), surface `type.__call__` as a `method-wrapper` bound to the
        // class — exactly as CPython does (`C.__call__ ==
        // <method-wrapper '__call__' of type object at 0x...>`).  This keeps
        // `hasattr(C, '__call__')` consistent with `callable(C)`, and
        // `C.__call__(...)` constructs an instance just like `C(...)`.
        // Restricted to `__call__` so that other `type`-only dunders that pyrust
        // does not model are unaffected, and only when no user metaclass
        // overrides `__call__` (handled by the `metaclass_dunder` path above).
        if name == "__call__" {
            return Ok(pyrust_builtins::type_call_wrapper::type_call_wrapper(
                Value::py_class(Rc::clone(&class)),
            ));
        }
        // Issue #3881: non-data descriptors defined on `type` bind to the class
        // instance when the class's own MRO does not define them.
        if !is_type_singleton
            && let Some(bound) = super::builtin_methods::bind_type_metaclass_fallback(&class, name)
        {
            return Ok(bound);
        }
        let class_name = class.borrow().name.clone();
        Err(PyError::attribute_error(
            format!("type object '{}' has no attribute '{}'", class_name, name),
            Some(name.to_string()),
            Some(Value::py_class(Rc::clone(&class))),
        ))
    }

    /// The CPython `slot_tp_getattr_hook` fallback: if `class` defines
    /// `__getattr__`, invoke it as `__getattr__(instance, name)` and return the
    /// result; otherwise return `None` so the caller proceeds (re-raising the
    /// original `AttributeError`, or continuing normal lookup).
    ///
    /// Shared by the three sites in `get_attr_instance_raw` that previously
    /// inlined this identical lookup-and-invoke (two on a descriptor `__get__`
    /// raising `AttributeError`, one as the final no-attribute fallback).
    fn try_invoke_getattr_hook(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
        instance: &Rc<RefCell<PyInstance>>,
        name: &str,
    ) -> Option<Result<Value>> {
        let getattr_val = lookup_class_attr(class, "__getattr__")?;
        Some(invoke_class_method(
            self,
            getattr_val,
            Value::py_instance(Rc::clone(instance)),
            &[ExpandedCallArg {
                name: None,
                value: Value::string(name),
            }],
        ))
    }
}

/// Compute CPython-compatible type layout integers for `type`'s read-only
/// member descriptors (`__basicsize__`, `__itemsize__`, `__flags__`,
/// `__dictoffset__`, `__weakrefoffset__`), issue #3881.
#[cold]
#[inline(never)]
pub(crate) fn type_layout_int(class: &Rc<RefCell<PyClass>>, attr: &str) -> Value {
    let is_type = Rc::ptr_eq(class, &type_class_singleton());
    let is_immutable = is_type
        || Rc::ptr_eq(class, &object_class_singleton())
        || crate::interpreter::is_primitive_class(class)
        || class_has_builtin_type_metadata(class);
    let is_heap = !is_immutable;
    let is_basetype = {
        let borrowed = class.borrow();
        borrowed.non_subclassable_name.is_none()
            && !matches!(
                borrowed.canonical_tag,
                Some(
                    pyrust_core::CanonicalClassTag::Bool
                        | pyrust_core::CanonicalClassTag::NoneType
                        | pyrust_core::CanonicalClassTag::Ellipsis
                        | pyrust_core::CanonicalClassTag::NotImplementedType
                        | pyrust_core::CanonicalClassTag::MappingProxy
                        | pyrust_core::CanonicalClassTag::GenericAlias
                )
            )
            && !Rc::ptr_eq(class, &crate::interpreter::function_type_singleton())
            && !Rc::ptr_eq(class, &crate::interpreter::method_type_singleton())
    };
    let n: i64 = match attr {
        "__basicsize__" => {
            if is_type {
                920
            } else if is_heap {
                16
            } else {
                24
            }
        }
        "__itemsize__" => {
            if is_type {
                40
            } else if matches!(
                class.borrow().canonical_tag,
                Some(pyrust_core::CanonicalClassTag::Int)
            ) {
                4
            } else if matches!(
                class.borrow().canonical_tag,
                Some(pyrust_core::CanonicalClassTag::Tuple)
            ) {
                8
            } else if matches!(
                class.borrow().canonical_tag,
                Some(pyrust_core::CanonicalClassTag::Bytes | pyrust_core::CanonicalClassTag::Str)
            ) {
                1
            } else {
                0
            }
        }
        "__dictoffset__" => {
            if is_type {
                264
            } else if is_heap && !class_suppresses_instance_dict(class) {
                -1
            } else {
                0
            }
        }
        "__weakrefoffset__" => {
            if is_type {
                368
            } else if is_heap && !class_suppresses_instance_dict(class) {
                -32
            } else {
                0
            }
        }
        "__flags__" => {
            const TPFLAGS_IMMUTABLETYPE: i64 = 1 << 8;
            const TPFLAGS_HEAPTYPE: i64 = 1 << 9;
            const TPFLAGS_BASETYPE: i64 = 1 << 10;
            const TPFLAGS_READY: i64 = 1 << 12;
            const TPFLAGS_HAVE_GC: i64 = 1 << 14;
            const TPFLAGS_IS_ABSTRACT: i64 = 1 << 20;
            const TPFLAGS_LONG_SUBCLASS: i64 = 1 << 24;
            const TPFLAGS_LIST_SUBCLASS: i64 = 1 << 25;
            const TPFLAGS_TUPLE_SUBCLASS: i64 = 1 << 26;
            const TPFLAGS_BYTES_SUBCLASS: i64 = 1 << 27;
            const TPFLAGS_UNICODE_SUBCLASS: i64 = 1 << 28;
            const TPFLAGS_DICT_SUBCLASS: i64 = 1 << 29;
            const TPFLAGS_BASE_EXC_SUBCLASS: i64 = 1 << 30;
            const TPFLAGS_TYPE_SUBCLASS: i64 = 1 << 31;

            let mut flags = TPFLAGS_READY;
            if is_heap {
                flags |= TPFLAGS_HEAPTYPE | TPFLAGS_HAVE_GC;
            } else {
                flags |= TPFLAGS_IMMUTABLETYPE;
            }
            if is_basetype {
                flags |= TPFLAGS_BASETYPE;
            }
            if is_type || class_is_subclass_of(class, &type_class_singleton()) {
                flags |= TPFLAGS_TYPE_SUBCLASS | TPFLAGS_HAVE_GC;
            }
            if class
                .borrow()
                .attrs
                .get("__abstractmethods__")
                .is_some_and(|v| {
                    !pyrust_builtins::native_field_descriptor::is_native_field_descriptor(v)
                        && v.truthy_raw()
                })
            {
                flags |= TPFLAGS_IS_ABSTRACT;
            }
            match class.borrow().canonical_tag {
                Some(
                    pyrust_core::CanonicalClassTag::Int | pyrust_core::CanonicalClassTag::Bool,
                ) => {
                    flags |= TPFLAGS_LONG_SUBCLASS;
                }
                Some(pyrust_core::CanonicalClassTag::List) => {
                    flags |= TPFLAGS_LIST_SUBCLASS | TPFLAGS_HAVE_GC;
                }
                Some(pyrust_core::CanonicalClassTag::Tuple) => {
                    flags |= TPFLAGS_TUPLE_SUBCLASS | TPFLAGS_HAVE_GC;
                }
                Some(pyrust_core::CanonicalClassTag::Bytes) => {
                    flags |= TPFLAGS_BYTES_SUBCLASS;
                }
                Some(pyrust_core::CanonicalClassTag::Str) => {
                    flags |= TPFLAGS_UNICODE_SUBCLASS;
                }
                Some(pyrust_core::CanonicalClassTag::Dict) => {
                    flags |= TPFLAGS_DICT_SUBCLASS | TPFLAGS_HAVE_GC;
                }
                _ => {
                    if class.borrow().builtin_exception_name.is_some() {
                        flags |= TPFLAGS_BASE_EXC_SUBCLASS | TPFLAGS_HAVE_GC;
                    }
                }
            }
            flags
        }
        _ => 0,
    };
    Value::int(n)
}

/// Whether `class` is one of the interpreter-owned built-in types, whose
/// `__module__` / `__doc__` / `__text_signature__` `type` supplies virtually.
///
/// These tags live only on the concrete interpreter-owned type.
/// `is_exception_class` deliberately walks the base chain and would therefore
/// misclassify every Python-defined Exception subclass (including copy.Error
/// and dataclasses.FrozenInstanceError) as a built-in type, hiding its own
/// `__module__` / `__doc__`.
pub(crate) fn class_has_builtin_type_metadata(class: &Rc<RefCell<PyClass>>) -> bool {
    let has_native_identity = {
        let borrowed = class.borrow();
        borrowed.canonical_tag.is_some() || borrowed.builtin_exception_name.is_some()
    };
    has_native_identity
        || Rc::ptr_eq(class, &crate::interpreter::method_type_singleton())
        || Rc::ptr_eq(class, &crate::interpreter::function_type_singleton())
        || Rc::ptr_eq(class, &crate::interpreter::type_class_singleton())
        || crate::interpreter::is_untagged_builtin_type_class(class)
}

/// `type.__text_signature__` (#3796): CPython's Argument Clinic signature of
/// a built-in type (`list` → `(iterable=(), /)`), or for any other class the
/// signature its docstring embeds the way C types do (`"C(a, b)\n--\n\n..."`
/// → `(a, b)`); `None` otherwise.
fn class_text_signature(class: &Rc<RefCell<PyClass>>) -> Option<String> {
    if class_has_builtin_type_metadata(class) {
        let name = class.borrow().name.clone();
        return pyrust_builtins::text_signature::type_signature(&name)
            .flatten()
            .map(str::to_string);
    }
    let borrowed = class.borrow();
    let doc = borrowed.attrs.get("__doc__")?;
    signature_from_internal_doc(&borrowed.name, doc.as_str()?).map(str::to_string)
}

/// `_PyType_GetTextSignatureFromInternalDoc(name, doc)`: the `(...)` after
/// the type's name at the start of `doc`, when it ends with the `)\n--\n\n`
/// marker before any blank line.
fn signature_from_internal_doc<'a>(name: &str, doc: &'a str) -> Option<&'a str> {
    const END_MARKER: &str = ")\n--\n\n";
    // For dotted names like classes, only use the last component.
    let name = name.rsplit('.').next().unwrap_or(name);
    let start = doc.strip_prefix(name)?;
    if !start.starts_with('(') {
        return None;
    }
    let bytes = start.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index..].starts_with(END_MARKER.as_bytes()) {
            // Keep the final ')'.
            return Some(&start[..=index]);
        }
        if bytes[index] == b'\n' && bytes.get(index + 1) == Some(&b'\n') {
            return None;
        }
        index += 1;
    }
    None
}
