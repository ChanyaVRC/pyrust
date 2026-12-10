/// Returns `true` if `val` is a data descriptor: it defines `__set__` or
/// `__delete__` on its type.  Data descriptors take priority over instance
/// `__dict__` in CPython's attribute lookup (PEP 3107 / Data Model §3.3.2).
///
/// For `property` (a BuiltinObject), it is always a data descriptor.
/// For user `PyInstance` values, we look up `__set__` or `__delete__` on the
/// instance's class.  Other value kinds are never descriptors.
pub(super) fn is_data_descriptor(val: &Value) -> bool {
    // property is always a data descriptor (has fget/fset/fdel slots).
    if pyrust_builtins::property::property_partial_slot(val) == Some(None) {
        return true;
    }
    // A `__slots__` member_descriptor is a data descriptor (it defines
    // __get__/__set__/__delete__), so it takes priority over instance storage
    // and reading an unset slot raises AttributeError (issue #2084).
    if pyrust_builtins::member_descriptor::as_member_descriptor(val).is_some() {
        return true;
    }
    // Issue #3816: `property.fget`, `staticmethod.__func__`, … are member /
    // getset descriptors over the native backing of a subclass instance.
    if pyrust_builtins::native_field_descriptor::is_native_field_descriptor(val) {
        return true;
    }
    if let ValueKind::PyInstance(inst) = val.kind() {
        let class = Rc::clone(&inst.borrow().class);
        return class_slot_answer(&class, ClassSlotQuestion::Set)
            || class_slot_answer(&class, ClassSlotQuestion::Delete);
    }
    false
}

/// Returns `true` if `val` is a data descriptor that also defines `__get__`,
/// i.e. one whose `__get__` must run *before* the instance `__dict__` on reads.
///
/// CPython's `_PyObject_GenericGetAttrWithDict` only lets a class attribute
/// shadow the instance dict when `tp_descr_get` is set *and* the type is a
/// data descriptor.  A descriptor defining only `__set__` / `__delete__`
/// (issue #3365) has no read hook: the instance `__dict__` entry wins, and
/// with no entry the descriptor object itself is returned.  Every builtin data
/// descriptor (`property`, `__slots__` member descriptors, ...) implements
/// `__get__`, so only user `PyInstance` descriptors need the extra probe.
pub(super) fn is_data_descriptor_with_get(val: &Value) -> bool {
    is_data_descriptor(val) && descriptor_defines_get(val, true)
}

/// Whether `val`'s type defines `__get__`, given its already-computed
/// [`is_data_descriptor`] answer `is_data`.
///
/// Every builtin data descriptor (`property`, `__slots__` members, ...)
/// implements `__get__`.  Among the remaining values only a user `PyInstance`
/// (whose class is probed) and the one-argument `super(cls)` can: an unbound
/// super object's type defines `tp_descr_get` but no `__set__`/`__delete__`,
/// so stored as a class attribute it binds to the instance on access (#2704)
/// and must flow through the generic descriptor protocol.
///
/// Splitting this from [`is_data_descriptor`] lets the instance lookup
/// classify a class attribute once for both the data-descriptor step and the
/// non-data step, instead of repeating the `__set__` / `__delete__` MRO walks.
pub(super) fn descriptor_defines_get(val: &Value, is_data: bool) -> bool {
    match val.kind() {
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            class_slot_answer(&class, ClassSlotQuestion::Get)
        }
        ValueKind::SuperProxyUnbound { .. } => true,
        _ => is_data,
    }
}

/// Returns `true` if `val` is a non-data descriptor: defines `__get__` on
/// its type but NOT `__set__` or `__delete__`.  Non-data descriptors are
/// checked after instance `__dict__` in CPython's lookup order
/// (`functools.cached_property` is one).
fn is_non_data_descriptor(val: &Value) -> bool {
    // `__get__` first: a plain object stored on a class answers after one
    // MRO miss instead of probing `__set__` / `__delete__` as well.
    descriptor_defines_get(val, false) && !is_data_descriptor(val)
}

/// Call `descriptor.__get__(instance, owner)` and return the result.
///
/// Execute a directly-invoked property descriptor dunder bound via
/// `p.__get__` / `p.__set__` / `p.__delete__`.
///
/// `prop` is the property object; `kind` selects the dunder; `args` are the
/// call-site arguments.  The "no setter/deleter/getter" errors name the
/// property when it recorded one via `__set_name__` (issue #1846), else use
/// CPython's unnamed form (`property of '<owner>' object has no <which>`).
pub(crate) fn dispatch_property_method(
    interp: &mut Interpreter,
    prop: &Value,
    kind: pyrust_builtins::property::PropertyMethodKind,
    args: &[Value],
) -> Result<Value> {
    use pyrust_builtins::property::PropertyMethodKind as K;
    // CPython's slot wrappers validate arity (and raise TypeError) before the
    // missing-accessor AttributeError. __get__ takes obj + optional owner,
    // __set__ takes obj + value, __delete__ takes obj.
    match kind {
        K::Get => {
            if args.is_empty() || args.len() > 2 {
                return Err(pyrust_core::type_err!(
                    "expected 1 or 2 arguments, got {}",
                    args.len()
                ));
            }
            // Class-level access (`obj is None`) returns the property itself,
            // but only when an owner is supplied: CPython rejects
            // `__get__(None)` / `__get__(None, None)` with
            // `__get__(None, None) is invalid`.
            let obj = args[0].clone();
            if obj.is_none() {
                let owner = args.get(1).cloned().unwrap_or_else(Value::none);
                if owner.is_none() {
                    return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
                }
                return Ok(prop.clone());
            }
            let fget = pyrust_builtins::property::with_property(prop, |s| (*s.fget).clone())
                .unwrap_or_else(Value::none);
            if fget.is_none() {
                return Err(property_accessor_error(interp, prop, &obj, K::Get)?);
            }
            interp.call_function_expanded(
                fget,
                &[ExpandedCallArg {
                    name: None,
                    value: obj,
                }],
            )
        }
        K::Set => {
            if args.len() != 2 {
                return Err(pyrust_core::type_err!(
                    "expected 2 arguments, got {}",
                    args.len()
                ));
            }
            let obj = args[0].clone();
            let value = args[1].clone();
            let fset = pyrust_builtins::property::with_property(prop, |s| (*s.fset).clone())
                .unwrap_or_else(Value::none);
            if fset.is_none() {
                return Err(property_accessor_error(interp, prop, &obj, K::Set)?);
            }
            interp.call_function_expanded(
                fset,
                &[
                    ExpandedCallArg {
                        name: None,
                        value: obj,
                    },
                    ExpandedCallArg { name: None, value },
                ],
            )
        }
        K::Delete => {
            if args.len() != 1 {
                return Err(pyrust_core::type_err!(
                    "expected 1 argument, got {}",
                    args.len()
                ));
            }
            let obj = args[0].clone();
            let fdel = pyrust_builtins::property::with_property(prop, |s| (*s.fdel).clone())
                .unwrap_or_else(Value::none);
            if fdel.is_none() {
                return Err(property_accessor_error(interp, prop, &obj, K::Delete)?);
            }
            interp.call_function_expanded(
                fdel,
                &[ExpandedCallArg {
                    name: None,
                    value: obj,
                }],
            )
        }
    }
}

/// CPython's property-accessor error:
/// `property '<name>' of '<owner>' object has no <which>`, or the unnamed
/// `property of '<owner>' object has no <which>` when the property was never
/// bound in a class body (no `__set_name__`; issue #1846).
fn property_accessor_error(
    interp: &mut Interpreter,
    prop: &Value,
    instance: &Value,
    kind: pyrust_builtins::property::PropertyMethodKind,
) -> Result<PyError> {
    let owner = value_type_name_str(instance);
    let name = pyrust_builtins::property::with_property(prop, |s| s.name.clone()).flatten();
    let prop_desc = property_description(interp, name.as_ref())?;
    let which = kind.accessor_name();
    Ok(pyrust_core::py_err!(
        "AttributeError",
        "{prop_desc} of '{owner}' object has no {which}"
    ))
}

/// Render the optional object retained by `property.__set_name__`.
///
/// CPython stores the name object verbatim and formats it with `%R` only when
/// an accessor error is raised. Keeping the rendering here, in the runtime
/// formatting domain, lets user-defined `__repr__` participate without making
/// `pyrust-builtins` depend on interpreter dispatch.
fn property_description(interp: &mut Interpreter, name: Option<&Value>) -> Result<String> {
    match name {
        Some(name) => Ok(format!(
            "{} {}",
            pyrust_builtins::property::TYPE_NAME,
            super::render_value_repr(interp, name)?
        )),
        None => Ok(pyrust_builtins::property::TYPE_NAME.to_string()),
    }
}

/// Read a `__slots__` slot value from an instance's storage (issue #2084).
/// `instance` must be a `PyInstance`; an unset slot raises AttributeError.
fn member_descriptor_get(
    instance: &Value,
    slot_id: pyrust_core::MemberSlotId,
    slot_name: &str,
) -> Result<Value> {
    if let ValueKind::PyInstance(inst) = instance.kind() {
        if let Some(v) = inst.borrow().attrs.get_member_slot(slot_id).cloned() {
            return Ok(v);
        }
        let class_name = inst.borrow().class.borrow().name.clone();
        return Err(pyrust_core::py_err!(
            "AttributeError",
            "'{class_name}' object has no attribute '{slot_name}'"
        ));
    }
    Ok(Value::none())
}

/// The callable a native `staticmethod` / `classmethod` value wraps
/// (`__func__` / `__wrapped__`), or `None` for any other value (issue #3816).
pub(crate) fn descriptor_wrapped_callable(backing: &Value) -> Option<Value> {
    if let ValueKind::UserFunction(function) = backing.kind() {
        if !matches!(
            function.kind,
            UserFunctionKind::StaticMethod | UserFunctionKind::ClassMethod
        ) {
            return None;
        }
        return Some(match function.wrapped_func.as_ref() {
            Some(inner) => Value::user_function(Rc::clone(inner)),
            None => Value::with_function_kind(Rc::clone(function), UserFunctionKind::Regular),
        });
    }
    pyrust_builtins::classmethod::as_static_method_any(backing).or_else(|| {
        pyrust_builtins::classmethod::with_class_method_any(backing, |state| state.wrapped.clone())
    })
}

/// CPython `_PyObject_IsAbstract`: a missing `__isabstractmethod__` is false.
pub(crate) fn callable_is_abstract(interp: &mut Interpreter, callable: &Value) -> Result<bool> {
    if callable.is_none() {
        return Ok(false);
    }
    match interp.get_attr(callable, "__isabstractmethod__") {
        Ok(flag) => interp.truthy_value(&flag),
        Err(error) if error.class_name_is("AttributeError") => Ok(false),
        Err(error) => Err(error),
    }
}

/// Read the field a descriptor type's member / getset descriptor exposes from
/// an exact native `backing` value (issue #3816).  Each arm reads the native
/// representation directly so no lookup re-enters the class dictionary.
pub(crate) fn read_descriptor_type_field(
    interp: &mut Interpreter,
    backing: &Value,
    kind: crate::interpreter::BuiltinTypeClass,
    attr: &str,
) -> Result<Value> {
    use crate::interpreter::BuiltinTypeClass as K;
    match kind {
        // The property attribute path answers every field explicitly.
        K::Property => interp.get_attr(backing, attr),
        K::StaticMethod | K::ClassMethod => {
            if attr == "__dict__" {
                return match backing.kind() {
                    ValueKind::UserFunction(func) => Ok(func_attrs_rc(func).borrow().clone()),
                    _ => interp.ensure_method_wrapper_any_dict(backing),
                };
            }
            let callable = descriptor_wrapped_callable(backing).unwrap_or_else(Value::none);
            if attr == "__isabstractmethod__" {
                return callable_is_abstract(interp, &callable).map(Value::bool_);
            }
            Ok(callable)
        }
        K::Super => Ok(match (backing.kind(), attr) {
            (ValueKind::SuperProxy { class, .. }, "__thisclass__")
            | (ValueKind::SuperProxyClass { class, .. }, "__thisclass__")
            | (ValueKind::SuperProxyUnbound { class }, "__thisclass__") => {
                Value::py_class(Rc::clone(class))
            }
            (ValueKind::SuperProxy { instance, .. }, "__self__") => {
                Value::py_instance(Rc::clone(instance))
            }
            (ValueKind::SuperProxy { instance, .. }, "__self_class__") => {
                Value::py_class(Rc::clone(&instance.borrow().class))
            }
            (ValueKind::SuperProxyClass { obj_class, .. }, "__self__" | "__self_class__") => {
                Value::py_class(Rc::clone(obj_class))
            }
            _ => Value::none(),
        }),
        _ => Err(PyError::runtime(format!(
            "internal: {} has no native fields",
            kind.class_name()
        ))),
    }
}

/// The descriptor type owning a native field descriptor.
fn native_field_owner(
    info: pyrust_builtins::native_field_descriptor::NativeFieldInfo,
) -> Result<crate::interpreter::BuiltinTypeClass> {
    crate::interpreter::BuiltinTypeClass::from_class_name(info.owner_name).ok_or_else(|| {
        PyError::runtime(format!(
            "internal: unknown native field owner '{}'",
            info.owner_name
        ))
    })
}

fn native_field_wrong_receiver_with_desc(
    descriptor: &Value,
    info: pyrust_builtins::native_field_descriptor::NativeFieldInfo,
    instance: &Value,
) -> PyError {
    let actual = value_type_name_str(instance);
    let owner = pyrust_builtins::native_field_descriptor::native_field_owner_display_name(
        descriptor, &info,
    );
    pyrust_core::type_err!(
        "descriptor '{}' for '{}' objects doesn't apply to a '{}' object",
        info.attr_name,
        owner,
        actual
    )
}

fn native_field_wrong_receiver(
    info: pyrust_builtins::native_field_descriptor::NativeFieldInfo,
    instance: &Value,
) -> PyError {
    let actual = value_type_name_str(instance);
    pyrust_core::type_err!(
        "descriptor '{}' for '{}' objects doesn't apply to a '{}' object",
        info.attr_name,
        info.owner_name,
        actual
    )
}

/// Whether `instance` is a Python subclass instance of `kind` (whatever its
/// initialisation state).
fn is_descriptor_subclass_instance(
    instance: &Value,
    kind: crate::interpreter::BuiltinTypeClass,
) -> bool {
    match instance.kind() {
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            class_is_subclass_of(&class, &kind.singleton())
        }
        _ => false,
    }
}

/// `member.__get__(instance)` / `getset.__get__(instance)` for a native field
/// descriptor (issues #3816, #3860).
#[cold]
#[inline(never)]
pub(crate) fn native_field_get(
    interp: &mut Interpreter,
    descriptor: &Value,
    info: pyrust_builtins::native_field_descriptor::NativeFieldInfo,
    instance: &Value,
) -> Result<Value> {
    use pyrust_builtins::native_field_descriptor::NativeFieldDomain;
    match info.domain {
        NativeFieldDomain::DescriptorType => {
            let kind = native_field_owner(info)?;
            if let Some(backing) = crate::interpreter::descriptor_type_backing(instance, kind) {
                return read_descriptor_type_field(interp, &backing, kind, info.attr_name);
            }
            if is_descriptor_subclass_instance(instance, kind) {
                // An instance whose `__init__` never ran reads CPython's NULL fields.
                return Ok(match info.kind {
                    pyrust_builtins::native_field_descriptor::NativeFieldKind::Member => {
                        Value::none()
                    }
                    pyrust_builtins::native_field_descriptor::NativeFieldKind::Getset => {
                        Value::bool_(false)
                    }
                });
            }
            Err(native_field_wrong_receiver(info, instance))
        }
        NativeFieldDomain::Range => {
            pyrust_builtins::numeric_attrs_descriptor::range_attr(instance, info.attr_name)
                .ok_or_else(|| native_field_wrong_receiver(info, instance))
        }
        NativeFieldDomain::Slice => match instance.kind() {
            ValueKind::BuiltinObject { ops, state }
                if pyrust_builtins::slice::is_slice_ops(ops) =>
            {
                ops.getattr(state, info.attr_name)
                    .ok_or_else(|| native_field_wrong_receiver(info, instance))
            }
            _ => Err(native_field_wrong_receiver(info, instance)),
        },
        NativeFieldDomain::Complex => {
            let backing =
                effective_builtin_receiver(instance, &[]).unwrap_or_else(|| instance.clone());
            if matches!(backing.kind(), ValueKind::Complex(_, _))
                && let Some(val) = pyrust_builtins::numeric_attrs_descriptor::complex_attr(
                    &backing,
                    info.attr_name,
                )
            {
                return Ok(val);
            }
            Err(native_field_wrong_receiver(info, instance))
        }
        NativeFieldDomain::Exception => exception_native_field_get(interp, info, instance),
        NativeFieldDomain::MemoryView => {
            if !pyrust_builtins::memoryview::is_memoryview(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match pyrust_builtins::memoryview::getattr_checked(instance, info.attr_name)? {
                Some(val) => Ok(val),
                None => Err(native_field_wrong_receiver(info, instance)),
            }
        }
        NativeFieldDomain::Code => match instance.kind() {
            ValueKind::BuiltinObject { ops, state } if pyrust_builtins::code::is_code_ops(ops) => {
                ops.getattr(state, info.attr_name)
                    .ok_or_else(|| native_field_wrong_receiver(info, instance))
            }
            _ => Err(native_field_wrong_receiver(info, instance)),
        },
        NativeFieldDomain::Frame => {
            if !pyrust_builtins::frame::is_frame(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.attr_name {
                "f_locals" => interp.refresh_live_frame_locals_for_attribute(instance),
                "f_back" => {
                    if let Some(back) = interp.live_frame_back_for_attribute(instance) {
                        return Ok(back);
                    }
                }
                "f_lineno" | "f_lasti" => {
                    if let Some(live) = interp.live_frame_attribute(instance, info.attr_name) {
                        return Ok(live);
                    }
                }
                _ => {}
            }
            match instance.kind() {
                ValueKind::BuiltinObject { ops, state } => ops
                    .getattr(state, info.attr_name)
                    .ok_or_else(|| native_field_wrong_receiver(info, instance)),
                _ => Err(native_field_wrong_receiver(info, instance)),
            }
        }
        NativeFieldDomain::Traceback => match instance.kind() {
            ValueKind::BuiltinObject { ops, state }
                if pyrust_builtins::traceback::is_traceback_ops(ops) =>
            {
                ops.getattr(state, info.attr_name)
                    .ok_or_else(|| native_field_wrong_receiver(info, instance))
            }
            _ => Err(native_field_wrong_receiver(info, instance)),
        },
        NativeFieldDomain::Generator
        | NativeFieldDomain::Coroutine
        | NativeFieldDomain::AsyncGenerator => {
            let expected_kind = match info.domain {
                NativeFieldDomain::Generator => GeneratorKind::Generator,
                NativeFieldDomain::Coroutine => GeneratorKind::Coroutine,
                NativeFieldDomain::AsyncGenerator => GeneratorKind::AsyncGenerator,
                _ => unreachable!(),
            };
            let ValueKind::Generator(cell) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if cell.kind() != expected_kind {
                return Err(native_field_wrong_receiver(info, instance));
            }
            let cell = Rc::clone(cell);
            interp.get_generator_attribute(instance, &cell, info.attr_name)
        }
        NativeFieldDomain::Cell => {
            if !pyrust_builtins::cell::is_cell(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            pyrust_builtins::cell::get_cell_contents(instance)
        }
        NativeFieldDomain::Type => {
            let ValueKind::PyClass(cls) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            let cls = Rc::clone(cls);
            interp.get_attr_class(cls, info.attr_name)
        }
        NativeFieldDomain::Function => {
            let ValueKind::UserFunction(func) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if func.kind != UserFunctionKind::Regular {
                return Err(native_field_wrong_receiver(info, instance));
            }
            let func = Rc::clone(func);
            interp.get_function_attribute(instance, &func, info.attr_name)
        }
        NativeFieldDomain::Method => {
            if !is_method_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::MethodDescriptor => {
            if !is_method_descriptor_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::MemberDescriptor => {
            if !is_member_descriptor_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::GetSetDescriptor => {
            if !is_getset_descriptor_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::WrapperDescriptor => {
            if !is_wrapper_descriptor_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::ClassMethodDescriptor => {
            if !pyrust_builtins::classmethod::is_native_class_method_descriptor(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::MethodWrapper => {
            if !is_method_wrapper_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::BuiltinFunctionOrMethod => {
            if !is_builtin_function_or_method_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::Module => {
            let is_mod = match instance.kind() {
                ValueKind::PyModule(_) => true,
                ValueKind::PyInstance(inst) => class_is_subclass_of(
                    &inst.borrow().class,
                    &crate::interpreter::module_type_singleton(),
                ),
                _ => false,
            };
            if !is_mod {
                return Err(native_field_wrong_receiver(info, instance));
            }
            interp.get_attr(instance, info.attr_name)
        }
        NativeFieldDomain::SimpleNamespace => {
            let Some(owner) =
                pyrust_builtins::native_field_descriptor::native_field_owner_class(descriptor)
            else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            let ValueKind::PyInstance(inst) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if !class_is_subclass_of(&inst.borrow().class, &owner) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            if let Some(d) = inst.borrow().attrs.dict_ref() {
                return Ok(d.clone());
            }
            Ok(pyrust_builtins::instance_dict::instance_dict(Rc::clone(
                inst,
            )))
        }
        NativeFieldDomain::InstanceLayout => {
            let Some(owner) =
                pyrust_builtins::native_field_descriptor::native_field_owner_class(descriptor)
            else {
                return Err(native_field_wrong_receiver_with_desc(
                    descriptor, info, instance,
                ));
            };
            let ValueKind::PyInstance(inst) = instance.kind() else {
                return Err(native_field_wrong_receiver_with_desc(
                    descriptor, info, instance,
                ));
            };
            if !class_is_subclass_of(&inst.borrow().class, &owner) {
                return Err(native_field_wrong_receiver_with_desc(
                    descriptor, info, instance,
                ));
            }
            match info.attr_name {
                "__dict__" => {
                    if let Some(d) = inst.borrow().attrs.dict_ref() {
                        return Ok(d.clone());
                    }
                    Ok(pyrust_builtins::instance_dict::instance_dict(Rc::clone(
                        inst,
                    )))
                }
                "__weakref__" => {
                    let head = pyrust_core::weakref_target_addr(instance)
                        .and_then(|addr| pyrust_core::get_weakrefs(addr).into_iter().next())
                        .unwrap_or_else(Value::none);
                    Ok(head)
                }
                _ => Err(native_field_wrong_receiver_with_desc(
                    descriptor, info, instance,
                )),
            }
        }
        NativeFieldDomain::GenericAlias => {
            let backing =
                effective_builtin_receiver(instance, &[]).unwrap_or_else(|| instance.clone());
            let ValueKind::BuiltinObject { ops, state } = backing.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if !pyrust_builtins::generic_alias::is_generic_alias(&backing) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            ops.getattr(state, info.attr_name)
                .ok_or_else(|| native_field_wrong_receiver(info, instance))
        }
        NativeFieldDomain::UnionType => {
            let ValueKind::BuiltinObject { ops, state } = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if !pyrust_builtins::union_type::is_union_type(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            ops.getattr(state, info.attr_name)
                .ok_or_else(|| native_field_wrong_receiver(info, instance))
        }
        NativeFieldDomain::StructSeq => {
            let Some(owner) =
                pyrust_builtins::native_field_descriptor::native_field_owner_class(descriptor)
            else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            let ValueKind::PyInstance(inst) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if !class_is_subclass_of(&inst.borrow().class, &owner) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            inst.borrow()
                .attrs
                .get(info.attr_name)
                .cloned()
                .ok_or_else(|| {
                    pyrust_core::py_err!(
                        "AttributeError",
                        "'{}' object has no attribute '{}'",
                        info.owner_name,
                        info.attr_name
                    )
                })
        }
        NativeFieldDomain::Custom => {
            let Some(owner) =
                pyrust_builtins::native_field_descriptor::native_field_owner_class(descriptor)
            else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            let ValueKind::PyInstance(inst) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if !class_is_subclass_of(&inst.borrow().class, &owner) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            let Some((Some(getter), _)) =
                pyrust_builtins::native_field_descriptor::native_field_callbacks(descriptor)
            else {
                return Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute '{}' of '{}' objects is not readable",
                    info.attr_name,
                    info.owner_name
                ));
            };
            getter(instance)
        }
    }
}

/// Whether `value` is an instance of `types.MethodType` (`method`).
pub(crate) fn is_method_value(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::BoundMethod { .. } | ValueKind::ClassBoundMethod { .. }
    ) || pyrust_builtins::classmethod::as_bound_method_any(value).is_some()
        || pyrust_builtins::classmethod::as_class_bound_any(value).is_some()
}

/// Whether `value` is an instance of `types.MethodDescriptorType`.
pub(crate) fn is_method_descriptor_value(value: &Value) -> bool {
    match value.kind() {
        ValueKind::BuiltinFunction(name) => {
            super::builtin_methods::slot_wrapper_parts(name).is_none()
                && super::builtin_methods::method_descriptor_parts(name).is_some()
        }
        ValueKind::BuiltinObject { .. } => {
            pyrust_builtins::unbound_method_descriptor::as_unbound_method_descriptor(value)
                .is_some()
                || pyrust_builtins::numeric_attrs_descriptor::as_method_descriptor(value).is_some()
        }
        _ => false,
    }
}

/// Whether `value` is an instance of `types.MemberDescriptorType`.
pub(crate) fn is_member_descriptor_value(value: &Value) -> bool {
    pyrust_builtins::member_descriptor::is_member_descriptor(value)
        || pyrust_builtins::native_field_descriptor::as_native_field_descriptor(value).is_some_and(
            |info| info.kind == pyrust_builtins::native_field_descriptor::NativeFieldKind::Member,
        )
}

/// Whether `value` is an instance of `types.GetSetDescriptorType`.
pub(crate) fn is_getset_descriptor_value(value: &Value) -> bool {
    pyrust_builtins::numeric_attrs_descriptor::as_getset_descriptor(value).is_some()
        || pyrust_builtins::native_field_descriptor::as_native_field_descriptor(value).is_some_and(
            |info| info.kind == pyrust_builtins::native_field_descriptor::NativeFieldKind::Getset,
        )
}

/// Whether `value` is an instance of `types.WrapperDescriptorType`.
pub(crate) fn is_wrapper_descriptor_value(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::BuiltinFunction(name)
            if super::builtin_methods::slot_wrapper_parts(name).is_some()
    )
}

/// Whether `value` is an instance of `types.MethodWrapperType` (`method-wrapper`).
pub(crate) fn is_method_wrapper_value(value: &Value) -> bool {
    pyrust_builtins::type_call_wrapper::is_type_call_wrapper(value)
        || pyrust_builtins::bound_method::is_method_wrapper(value)
}

/// Whether `value` is an instance of `types.BuiltinFunctionType`
/// (`builtin_function_or_method`).
pub(crate) fn is_builtin_function_or_method_value(value: &Value) -> bool {
    match value.kind() {
        ValueKind::BuiltinFunction(name) => {
            pyrust_core::builtin_callable_presentation(name).type_name()
                == "builtin_function_or_method"
        }
        ValueKind::BuiltinObject { ops, .. } => {
            pyrust_builtins::super_bound_builtin::as_super_bound_builtin(value).is_some()
                || (!pyrust_builtins::bound_method::is_method_wrapper(value)
                    && ops.type_name() == "builtin_function_or_method")
        }
        _ => false,
    }
}

/// Shared `frame` field assignment / deletion logic used by both
/// `FrameType.<attr>.__set__` / `__delete__` and `frame.<attr> = ...` / `del`.
pub(crate) fn frame_native_field_store(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Option<Value>,
) -> Result<()> {
    match name {
        "f_trace" => match value {
            Some(val) => {
                let pin = !val.is_none();
                pyrust_builtins::frame::set_trace(target, val);
                interp.update_live_frame_trace_pin(target, pin);
                Ok(())
            }
            None => {
                pyrust_builtins::frame::set_trace(target, Value::none());
                interp.update_live_frame_trace_pin(target, false);
                Ok(())
            }
        },
        "f_trace_lines" => match value {
            Some(val) => {
                let ValueKind::Bool(b) = val.kind() else {
                    return Err(pyrust_core::type_err!("attribute value type must be bool"));
                };
                pyrust_builtins::frame::set_trace_lines(target, b);
                Ok(())
            }
            None => Err(pyrust_core::type_err!(
                "can't delete numeric/char attribute"
            )),
        },
        "f_trace_opcodes" => match value {
            Some(val) => {
                let ValueKind::Bool(b) = val.kind() else {
                    return Err(pyrust_core::type_err!("attribute value type must be bool"));
                };
                pyrust_builtins::frame::set_trace_opcodes(target, b);
                Ok(())
            }
            None => Err(pyrust_core::type_err!(
                "can't delete numeric/char attribute"
            )),
        },
        "f_lineno" => match value {
            Some(val) => interp.frame_set_lineno(target, val),
            None => Err(pyrust_core::py_err!(
                "AttributeError",
                "cannot delete attribute"
            )),
        },
        "f_code" | "f_back" | "f_globals" | "f_locals" | "f_builtins" | "f_lasti" => {
            Err(pyrust_core::py_err!(
                "AttributeError",
                "attribute '{name}' of 'frame' objects is not writable"
            ))
        }
        _ => Err(pyrust_core::py_err!(
            "AttributeError",
            "'frame' object has no attribute '{name}'"
        )),
    }
}

/// `__set__` (`value` is `Some`) / `__delete__` (`None`) of a native field
/// descriptor (issues #3816, #3860).
#[cold]
#[inline(never)]
pub(crate) fn native_field_store(
    interp: &mut Interpreter,
    descriptor: &Value,
    info: pyrust_builtins::native_field_descriptor::NativeFieldInfo,
    instance: &Value,
    value: Option<Value>,
) -> Result<()> {
    use pyrust_builtins::native_field_descriptor::{NativeFieldDomain, NativeFieldKind};
    match info.domain {
        NativeFieldDomain::DescriptorType => {
            let kind = native_field_owner(info)?;
            let backing = crate::interpreter::descriptor_type_backing(instance, kind);
            if backing.is_none() && !is_descriptor_subclass_instance(instance, kind) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.kind {
                NativeFieldKind::Member
                    if kind == crate::interpreter::BuiltinTypeClass::Property
                        && info.attr_name == "__doc__" =>
                {
                    if let Some(backing) = backing {
                        let doc = value.unwrap_or_else(Value::none);
                        pyrust_builtins::property::with_property_mut(&backing, |state| {
                            state.doc = Some(doc);
                        });
                    }
                    Ok(())
                }
                NativeFieldKind::Member => {
                    Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
                }
                NativeFieldKind::Getset
                    if matches!(
                        kind,
                        crate::interpreter::BuiltinTypeClass::StaticMethod
                            | crate::interpreter::BuiltinTypeClass::ClassMethod
                    ) && info.attr_name == "__dict__" =>
                {
                    match value {
                        Some(dict) => interp.assign_attr(instance.clone(), "__dict__", dict),
                        None => interp.delete_attr(instance.clone(), "__dict__"),
                    }
                }
                NativeFieldKind::Getset => Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute '{}' of '{}' objects is not writable",
                    info.attr_name,
                    info.owner_name
                )),
            }
        }
        NativeFieldDomain::Range => {
            if !matches!(
                instance.kind(),
                ValueKind::Range { .. } | ValueKind::BigRange { .. }
            ) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
        }
        NativeFieldDomain::Slice => {
            let is_slice = matches!(
                instance.kind(),
                ValueKind::BuiltinObject { ops, .. } if pyrust_builtins::slice::is_slice_ops(ops)
            );
            if !is_slice {
                return Err(native_field_wrong_receiver(info, instance));
            }
            Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
        }
        NativeFieldDomain::Complex => {
            let backing =
                effective_builtin_receiver(instance, &[]).unwrap_or_else(|| instance.clone());
            if !matches!(backing.kind(), ValueKind::Complex(_, _)) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
        }
        NativeFieldDomain::Exception => exception_native_field_store(interp, info, instance, value),
        NativeFieldDomain::MemoryView => {
            if !pyrust_builtins::memoryview::is_memoryview(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            Err(pyrust_core::py_err!(
                "AttributeError",
                "attribute '{}' of 'memoryview' objects is not writable",
                info.attr_name
            ))
        }
        NativeFieldDomain::Code => {
            if !pyrust_builtins::code::is_code(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.kind {
                NativeFieldKind::Member => {
                    Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
                }
                NativeFieldKind::Getset => Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute '{}' of 'code' objects is not writable",
                    info.attr_name
                )),
            }
        }
        NativeFieldDomain::Frame => {
            if !pyrust_builtins::frame::is_frame(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            frame_native_field_store(interp, instance, info.attr_name, value)
        }
        NativeFieldDomain::Traceback => {
            if !pyrust_builtins::traceback::is_traceback(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.attr_name {
                "tb_next" => match value {
                    Some(next) => pyrust_builtins::traceback::set_next(instance, next),
                    None => Err(pyrust_core::type_err!("can't delete tb_next attribute")),
                },
                "tb_lineno" => Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute 'tb_lineno' of 'traceback' objects is not writable"
                )),
                _ => Err(pyrust_core::py_err!("AttributeError", "readonly attribute")),
            }
        }
        NativeFieldDomain::Generator
        | NativeFieldDomain::Coroutine
        | NativeFieldDomain::AsyncGenerator => {
            let expected_kind = match info.domain {
                NativeFieldDomain::Generator => GeneratorKind::Generator,
                NativeFieldDomain::Coroutine => GeneratorKind::Coroutine,
                NativeFieldDomain::AsyncGenerator => GeneratorKind::AsyncGenerator,
                _ => unreachable!(),
            };
            let ValueKind::Generator(cell) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if cell.kind() != expected_kind {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.attr_name {
                "__name__" | "__qualname__" => match value {
                    Some(val) => {
                        let s = if let ValueKind::Str(s) = val.kind() {
                            s.to_string()
                        } else {
                            return Err(pyrust_core::type_err!(
                                "{} must be set to a string object",
                                info.attr_name
                            ));
                        };
                        if info.attr_name == "__name__" {
                            cell.set_name(&s);
                        } else {
                            cell.set_qualname(&s);
                        }
                        Ok(())
                    }
                    None => Err(pyrust_core::type_err!(
                        "{} must be set to a string object",
                        info.attr_name
                    )),
                },
                _ => match info.kind {
                    NativeFieldKind::Member => {
                        Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
                    }
                    NativeFieldKind::Getset => Err(pyrust_core::py_err!(
                        "AttributeError",
                        "attribute '{}' of '{}' objects is not writable",
                        info.attr_name,
                        info.owner_name
                    )),
                },
            }
        }
        NativeFieldDomain::Cell => {
            if !pyrust_builtins::cell::is_cell(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match value {
                Some(val) => pyrust_builtins::cell::set_cell_contents(instance, val),
                None => pyrust_builtins::cell::delete_cell_contents(instance),
            }
        }
        NativeFieldDomain::Type => {
            let ValueKind::PyClass(cls) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if info.kind == NativeFieldKind::Member {
                return Err(pyrust_core::py_err!("AttributeError", "readonly attribute"));
            }
            if matches!(
                info.attr_name,
                "__mro__" | "__dict__" | "__text_signature__"
            ) {
                return Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute '{}' of 'type' objects is not writable",
                    info.attr_name
                ));
            }
            let cls = Rc::clone(cls);
            match value {
                Some(val) => interp.assign_attr_class_raw(&cls, info.attr_name, val),
                None => interp.delete_attr_class_raw(&cls, info.attr_name),
            }
        }
        NativeFieldDomain::Function => {
            let ValueKind::UserFunction(func) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if func.kind != UserFunctionKind::Regular {
                return Err(native_field_wrong_receiver(info, instance));
            }
            let func = Rc::clone(func);
            match value {
                Some(val) => interp.assign_attr_function(&func, info.attr_name, val),
                None => interp.delete_attr(instance.clone(), info.attr_name),
            }
        }
        NativeFieldDomain::Method => {
            if !is_method_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.kind {
                NativeFieldKind::Member => {
                    Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
                }
                NativeFieldKind::Getset => Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute '{}' of 'method' objects is not writable",
                    info.attr_name
                )),
            }
        }
        NativeFieldDomain::MethodDescriptor
        | NativeFieldDomain::MemberDescriptor
        | NativeFieldDomain::GetSetDescriptor
        | NativeFieldDomain::WrapperDescriptor
        | NativeFieldDomain::ClassMethodDescriptor
        | NativeFieldDomain::MethodWrapper => {
            let ok = match info.domain {
                NativeFieldDomain::MethodDescriptor => is_method_descriptor_value(instance),
                NativeFieldDomain::MemberDescriptor => is_member_descriptor_value(instance),
                NativeFieldDomain::GetSetDescriptor => is_getset_descriptor_value(instance),
                NativeFieldDomain::WrapperDescriptor => is_wrapper_descriptor_value(instance),
                NativeFieldDomain::ClassMethodDescriptor => {
                    pyrust_builtins::classmethod::is_native_class_method_descriptor(instance)
                }
                NativeFieldDomain::MethodWrapper => is_method_wrapper_value(instance),
                _ => false,
            };
            if !ok {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.kind {
                NativeFieldKind::Member => {
                    Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
                }
                NativeFieldKind::Getset => Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute '{}' of '{}' objects is not writable",
                    info.attr_name,
                    info.owner_name
                )),
            }
        }
        NativeFieldDomain::BuiltinFunctionOrMethod => {
            if !is_builtin_function_or_method_value(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            if info.attr_name == "__module__" {
                return match value {
                    Some(val) => interp.assign_attr(instance.clone(), "__module__", val),
                    None => interp.delete_attr(instance.clone(), "__module__"),
                };
            }
            Err(pyrust_core::py_err!(
                "AttributeError",
                "attribute '{}' of '{}' objects is not writable",
                info.attr_name,
                info.owner_name
            ))
        }
        NativeFieldDomain::Module => {
            let is_mod = match instance.kind() {
                ValueKind::PyModule(_) => true,
                ValueKind::PyInstance(inst) => class_is_subclass_of(
                    &inst.borrow().class,
                    &crate::interpreter::module_type_singleton(),
                ),
                _ => false,
            };
            if !is_mod {
                return Err(native_field_wrong_receiver(info, instance));
            }
            if info.kind == NativeFieldKind::Member {
                return Err(pyrust_core::py_err!("AttributeError", "readonly attribute"));
            }
            match value {
                Some(val) => interp.assign_attr(instance.clone(), info.attr_name, val),
                None => interp.delete_attr(instance.clone(), info.attr_name),
            }
        }
        NativeFieldDomain::SimpleNamespace => {
            let Some(owner) =
                pyrust_builtins::native_field_descriptor::native_field_owner_class(descriptor)
            else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            let ValueKind::PyInstance(inst) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if !class_is_subclass_of(&inst.borrow().class, &owner) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
        }
        NativeFieldDomain::InstanceLayout => {
            let Some(owner) =
                pyrust_builtins::native_field_descriptor::native_field_owner_class(descriptor)
            else {
                return Err(native_field_wrong_receiver_with_desc(
                    descriptor, info, instance,
                ));
            };
            let ValueKind::PyInstance(inst) = instance.kind() else {
                return Err(native_field_wrong_receiver_with_desc(
                    descriptor, info, instance,
                ));
            };
            if !class_is_subclass_of(&inst.borrow().class, &owner) {
                return Err(native_field_wrong_receiver_with_desc(
                    descriptor, info, instance,
                ));
            }
            match info.attr_name {
                "__dict__" => match value {
                    Some(val) => replace_instance_dict(inst, &val),
                    None => {
                        inst.borrow_mut()
                            .attrs
                            .set_dict_ref(Value::dict(PyDict::default()));
                        Ok(())
                    }
                },
                "__weakref__" => {
                    let owner_name =
                        pyrust_builtins::native_field_descriptor::native_field_owner_display_name(
                            descriptor, &info,
                        );
                    Err(pyrust_core::py_err!(
                        "AttributeError",
                        "attribute '__weakref__' of '{owner_name}' objects is not writable"
                    ))
                }
                _ => Err(native_field_wrong_receiver_with_desc(
                    descriptor, info, instance,
                )),
            }
        }
        NativeFieldDomain::GenericAlias => {
            let backing =
                effective_builtin_receiver(instance, &[]).unwrap_or_else(|| instance.clone());
            if !pyrust_builtins::generic_alias::is_generic_alias(&backing) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.kind {
                NativeFieldKind::Member => {
                    Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
                }
                NativeFieldKind::Getset => Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute '{}' of 'types.GenericAlias' objects is not writable",
                    info.attr_name
                )),
            }
        }
        NativeFieldDomain::UnionType => {
            if !pyrust_builtins::union_type::is_union_type(instance) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            match info.kind {
                NativeFieldKind::Member => {
                    Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
                }
                NativeFieldKind::Getset => Err(pyrust_core::py_err!(
                    "AttributeError",
                    "attribute '{}' of 'types.UnionType' objects is not writable",
                    info.attr_name
                )),
            }
        }
        NativeFieldDomain::StructSeq => {
            let Some(owner) =
                pyrust_builtins::native_field_descriptor::native_field_owner_class(descriptor)
            else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            let ValueKind::PyInstance(inst) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if !class_is_subclass_of(&inst.borrow().class, &owner) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
        }
        NativeFieldDomain::Custom => {
            let Some(owner) =
                pyrust_builtins::native_field_descriptor::native_field_owner_class(descriptor)
            else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            let ValueKind::PyInstance(inst) = instance.kind() else {
                return Err(native_field_wrong_receiver(info, instance));
            };
            if !class_is_subclass_of(&inst.borrow().class, &owner) {
                return Err(native_field_wrong_receiver(info, instance));
            }
            let Some((_, Some(setter))) =
                pyrust_builtins::native_field_descriptor::native_field_callbacks(descriptor)
            else {
                return match info.kind {
                    NativeFieldKind::Member => {
                        Err(pyrust_core::py_err!("AttributeError", "readonly attribute"))
                    }
                    NativeFieldKind::Getset => Err(pyrust_core::py_err!(
                        "AttributeError",
                        "attribute '{}' of '{}' objects is not writable",
                        info.attr_name,
                        info.owner_name
                    )),
                };
            };
            setter(instance, value)
        }
    }
}

impl Interpreter {
    /// `__get__` / `__set__` / `__delete__` called on a native member / getset
    /// descriptor (CPython `wrap_descr_get`, `wrap_descr_set`,
    /// `wrap_descr_delete`).
    pub(crate) fn native_field_protocol_call(
        &mut self,
        descriptor: &Value,
        info: pyrust_builtins::native_field_descriptor::NativeFieldInfo,
        method: &str,
        args: &[Value],
        has_kw: bool,
    ) -> Result<Value> {
        if has_kw {
            return Err(pyrust_core::type_err!(
                "wrapper {method}() takes no keyword arguments"
            ));
        }
        match method {
            "__get__" => {
                if args.is_empty() {
                    return Err(pyrust_core::type_err!(
                        " expected at least 1 argument, got 0"
                    ));
                }
                if args.len() > 2 {
                    return Err(pyrust_core::type_err!(
                        " expected at most 2 arguments, got {}",
                        args.len()
                    ));
                }
                if args[0].is_none() {
                    if args.get(1).is_none_or(Value::is_none) {
                        return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
                    }
                    return Ok(descriptor.clone());
                }
                native_field_get(self, descriptor, info, &args[0])
            }
            "__set__" => {
                if args.len() != 2 {
                    return Err(pyrust_core::type_err!(
                        " expected 2 arguments, got {}",
                        args.len()
                    ));
                }
                native_field_store(self, descriptor, info, &args[0], Some(args[1].clone()))?;
                Ok(Value::none())
            }
            _ => {
                if args.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        args.len()
                    ));
                }
                native_field_store(self, descriptor, info, &args[0], None)?;
                Ok(Value::none())
            }
        }
    }
}

impl Interpreter {
    /// Lazily materialise and return the live `__dict__` of a `staticmethod` /
    /// `classmethod` wrapping a non-function callable (`staticmethod(len)`),
    /// copying the `functools.wraps` attributes from the wrapped callable.
    #[cold]
    #[inline(never)]
    pub(crate) fn ensure_method_wrapper_any_dict(&mut self, target: &Value) -> Result<Value> {
        if let Some(Some(existing)) =
            pyrust_builtins::classmethod::method_wrapper_any_dict_get(target)
        {
            return Ok(existing);
        }
        let mut dict = PyDict::default();
        if let Some(callable) = descriptor_wrapped_callable(target) {
            for attr in [
                "__module__",
                "__name__",
                "__qualname__",
                "__doc__",
                "__annotations__",
            ] {
                if let Ok(val) = self.get_attr(&callable, attr) {
                    dict.insert(PyKey::str_from(attr), val);
                }
            }
        }
        let dict_val = Value::dict(dict);
        pyrust_builtins::classmethod::method_wrapper_any_dict_set(target, dict_val.clone());
        Ok(dict_val)
    }

    /// Members of a `staticmethod` / `classmethod` wrapping a non-function
    /// callable (`staticmethod(len)`), issue #3816 / #3881.  `None` for every
    /// other value or name.
    pub(crate) fn method_wrapper_any_attribute(
        &mut self,
        target: &Value,
        name: &str,
    ) -> Result<Option<Value>> {
        use crate::interpreter::BuiltinTypeClass as K;
        let kind = match crate::interpreter::descriptor_type_of_builtin_object(target) {
            Some(kind @ (K::StaticMethod | K::ClassMethod)) => kind,
            _ => return Ok(None),
        };
        let Some(callable) = descriptor_wrapped_callable(target) else {
            return Ok(None);
        };
        match name {
            "__func__" | "__wrapped__" => Ok(Some(callable)),
            "__isabstractmethod__" => {
                callable_is_abstract(self, &callable).map(|flag| Some(Value::bool_(flag)))
            }
            "__dict__" => self.ensure_method_wrapper_any_dict(target).map(Some),
            // `functools.wraps` copies, read through the live `__dict__`.
            "__module__" | "__name__" | "__qualname__" | "__doc__" | "__annotations__" => {
                let dict = self.ensure_method_wrapper_any_dict(target)?;
                if let Some(v) = dict.as_dict().and_then(|d| d.get(&StrKey(name)).cloned()) {
                    return Ok(Some(v));
                }
                Ok(None)
            }
            _ if is_descriptor_type_method(kind, name) => {
                Ok(Some(bind_descriptor_type_slot(target, kind, name)))
            }
            _ => {
                if let Some(Some(dict)) =
                    pyrust_builtins::classmethod::method_wrapper_any_dict_get(target)
                    && let Some(v) = dict.as_dict().and_then(|d| d.get(&StrKey(name)).cloned())
                {
                    return Ok(Some(v));
                }
                Ok(None)
            }
        }
    }
}

/// `obj.name = value` / `del obj.name` on an exact native `property` /
/// `super` / `staticmethod` / `classmethod` / `range` / `slice` / `complex`
/// value whose type declares `name` as a native member or getset (issues
/// #3816, #3860).  `None` when the type has no such field, so the caller's
/// generic error path applies.
pub(crate) fn descriptor_type_field_store(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Option<Value>,
) -> Option<Result<()>> {
    let class = if let Some(kind) = crate::interpreter::exact_descriptor_type(target) {
        kind.singleton()
    } else if matches!(
        target.kind(),
        ValueKind::Complex(_, _) | ValueKind::Range { .. } | ValueKind::BigRange { .. }
    ) || matches!(
        target.kind(),
        ValueKind::BuiltinObject { ops, .. }
            if pyrust_builtins::slice::is_slice_ops(ops)
                || pyrust_builtins::memoryview::is_memoryview_ops(ops)
    ) {
        crate::interpreter::primitive_class_for_value(target)?
    } else if let ValueKind::BuiltinObject { ops, .. } = target.kind() {
        if pyrust_builtins::code::is_code_ops(ops) {
            crate::interpreter::OpaqueTypeClass::Code.singleton()
        } else if pyrust_builtins::traceback::is_traceback_ops(ops) {
            crate::interpreter::OpaqueTypeClass::Traceback.singleton()
        } else {
            return None;
        }
    } else {
        return None;
    };
    let field = class.borrow().attrs.get(name).cloned()?;
    let info = pyrust_builtins::native_field_descriptor::as_native_field_descriptor(&field)?;
    Some(native_field_store(interp, &field, info, target, value))
}
