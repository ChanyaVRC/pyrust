// Shared attribute-domain support.
/// Resolve the built-in exception family's native slot policy for this class
/// lookup.
///
/// A user exception subclass may override a native slot name with its own
/// class attribute. In that case normal descriptor/instance-dict precedence
/// applies and the internal slot remains available only to exception
/// machinery (for example `BaseException.__reduce__`).
fn active_exception_slot_policy(
    class: &Rc<RefCell<PyClass>>,
    name: &str,
) -> Option<ExceptionSlotPolicy> {
    let policy = exception_slot_policy(class, name)?;
    lookup_class_attr(class, name).is_none().then_some(policy)
}

#[derive(PartialEq, Eq)]
struct InstanceLayoutAdditions {
    names: Vec<String>,
}

/// Return whether instances of `class` support weak references (CPython 3.12).
///
/// Matches CPython's `tp_weaklistoffset != 0` rule: normal user heap classes
/// support weakrefs unless `__slots__` is declared without `'__weakref__'` and
/// no ancestor provides a weakref slot. Builtin `object`, built-in exceptions,
/// and variable-sized immutable builtins (`int`, `str`, `bytes`, `tuple`) do
/// not provide weakref slots.
pub(crate) fn has_non_weakrefable_varsize_base(cls: &Rc<RefCell<PyClass>>) -> bool {
    let (tag, base, extra) = {
        let b = cls.borrow();
        (b.canonical_tag, b.base.clone(), b.extra_bases.clone())
    };
    if matches!(
        tag,
        Some(
            pyrust_core::CanonicalClassTag::Int
                | pyrust_core::CanonicalClassTag::Bool
                | pyrust_core::CanonicalClassTag::Str
                | pyrust_core::CanonicalClassTag::Bytes
                | pyrust_core::CanonicalClassTag::Tuple
        )
    ) {
        return true;
    }
    base.as_ref().is_some_and(has_non_weakrefable_varsize_base)
        || extra.iter().any(has_non_weakrefable_varsize_base)
}

pub(crate) fn class_supports_weakref(class: &Rc<RefCell<PyClass>>) -> bool {
    if has_non_weakrefable_varsize_base(class) {
        return false;
    }
    class_layout_features(class).1
}

/// Return `(has_dict, has_weakref)` inherited from `class`'s direct bases.
pub(crate) fn inherited_layout_features(class: &Rc<RefCell<PyClass>>) -> (bool, bool) {
    let (base, extra_bases) = {
        let borrowed = class.borrow();
        (borrowed.base.clone(), borrowed.extra_bases.clone())
    };
    base.iter()
        .chain(extra_bases.iter())
        .map(class_layout_features)
        .fold((false, false), |(dict, weak), (base_dict, base_weak)| {
            (dict || base_dict, weak || base_weak)
        })
}

fn class_layout_features(class: &Rc<RefCell<PyClass>>) -> (bool, bool) {
    let (tag, builtin_exception, error_name, slots, base, extra_bases) = {
        let borrowed = class.borrow();
        (
            borrowed.canonical_tag,
            borrowed.builtin_exception_name,
            borrowed.error_name,
            borrowed.slots.clone(),
            borrowed.base.clone(),
            borrowed.extra_bases.clone(),
        )
    };
    if tag == Some(pyrust_core::CanonicalClassTag::Object) {
        return (false, false);
    }
    // BaseException has a native instance dict but no weakref slot. Among
    // built-in exceptions, CPython's `ExceptionGroup` is a heap type with a
    // `__weakref__` slot, while every other built-in exception has `(true, false)`.
    if let Some(exc_name) = builtin_exception {
        return (true, exc_name == "ExceptionGroup");
    }
    // `types.ModuleType` provides both `__dict__` and weakref slots.
    if crate::interpreter::is_module_type_class(class) {
        return (true, true);
    }
    // `types.SimpleNamespace` provides `__dict__` (member_descriptor), no weakref slot.
    if error_name == Some("types.SimpleNamespace") {
        return (true, false);
    }
    // Other canonical/native builtins are layout anchors. Their user
    // subclasses may add storage, but the native object itself contributes no
    // Python heap-type dict/weakref fields in pyrust's class model.
    if tag.is_some() {
        return (false, false);
    }
    let inherited = base
        .iter()
        .chain(extra_bases.iter())
        .map(class_layout_features)
        .fold((false, false), |(dict, weak), (base_dict, base_weak)| {
            (dict || base_dict, weak || base_weak)
        });
    match slots {
        None => (true, true),
        Some(names) => (
            inherited.0 || names.iter().any(|name| name == "__dict__"),
            inherited.1 || names.iter().any(|name| name == "__weakref__"),
        ),
    }
}

fn instance_layout_additions(class: &Rc<RefCell<PyClass>>) -> InstanceLayoutAdditions {
    let (slots, base, extra_bases) = {
        let borrowed = class.borrow();
        (
            borrowed.slots.clone(),
            borrowed.base.clone(),
            borrowed.extra_bases.clone(),
        )
    };
    let inherited = base
        .iter()
        .chain(extra_bases.iter())
        .map(class_layout_features)
        .fold((false, false), |(dict, weak), (base_dict, base_weak)| {
            (dict || base_dict, weak || base_weak)
        });
    let mut names = match slots {
        Some(names) => names.into_iter().collect(),
        None => {
            let mut names = Vec::with_capacity(2);
            if !inherited.0 {
                names.push("__dict__".to_string());
            }
            if !inherited.1 {
                names.push("__weakref__".to_string());
            }
            names
        }
    };
    names.sort_unstable();
    names.dedup();
    InstanceLayoutAdditions { names }
}

fn is_native_layout_anchor(class: &Rc<RefCell<PyClass>>) -> bool {
    #[cfg(feature = "capi")]
    if crate::interpreter::FOREIGN_LAYOUT_ANCHOR
        .get()
        .is_some_and(|is_foreign| is_foreign(class))
    {
        return true;
    }
    let borrowed = class.borrow();
    borrowed.canonical_tag.is_some() || borrowed.builtin_exception_name.is_some()
}

/// Find the first class in the primary-base chain that actually adds instance
/// storage. Layout-neutral heap classes (`__slots__ = ()`, or an ordinary
/// subclass whose base already supplies dict/weakref storage) are skipped,
/// matching CPython's `compatible_with_tp_base` walk.
fn effective_layout_root(mut class: Rc<RefCell<PyClass>>) -> Rc<RefCell<PyClass>> {
    loop {
        if is_native_layout_anchor(&class) || !instance_layout_additions(&class).names.is_empty() {
            return class;
        }
        let Some(base) = class.borrow().base.clone() else {
            return class;
        };
        class = base;
    }
}

fn same_optional_class(
    left: Option<&Rc<RefCell<PyClass>>>,
    right: Option<&Rc<RefCell<PyClass>>>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => Rc::ptr_eq(left, right),
        (None, None) => true,
        _ => false,
    }
}

/// CPython-compatible heap-type layout check for `obj.__class__ = NewType`.
///
/// Two distinct classes may exchange instances when their effective
/// layout-adding layer has the same direct bases and adds the same set of
/// slots. A native layout anchor (exception/primitive/object) is compatible
/// only with itself.
fn instance_layouts_compatible(old: &Rc<RefCell<PyClass>>, new: &Rc<RefCell<PyClass>>) -> bool {
    if Rc::ptr_eq(old, new) {
        return true;
    }
    let old_root = effective_layout_root(Rc::clone(old));
    let new_root = effective_layout_root(Rc::clone(new));
    if Rc::ptr_eq(&old_root, &new_root) {
        return true;
    }
    if is_native_layout_anchor(&old_root) || is_native_layout_anchor(&new_root) {
        return false;
    }
    let (old_base, old_extra) = {
        let borrowed = old_root.borrow();
        (borrowed.base.clone(), borrowed.extra_bases.clone())
    };
    let (new_base, new_extra) = {
        let borrowed = new_root.borrow();
        (borrowed.base.clone(), borrowed.extra_bases.clone())
    };
    same_optional_class(old_base.as_ref(), new_base.as_ref())
        && old_extra.len() == new_extra.len()
        && old_extra
            .iter()
            .zip(&new_extra)
            .all(|(left, right)| Rc::ptr_eq(left, right))
        && instance_layout_additions(&old_root) == instance_layout_additions(&new_root)
}

/// Map physical member cells between the two distinct local layout layers
/// accepted by [`instance_layouts_compatible`].
///
/// A member descriptor identity belongs to its declaring class. Compatible
/// sibling layouts may declare the same slot names in a different order, so
/// `__class__` reassignment preserves values by local name while inherited
/// descriptor identities remain untouched.
fn member_slot_retype_remap(
    old: &Rc<RefCell<PyClass>>,
    new: &Rc<RefCell<PyClass>>,
) -> Vec<(pyrust_core::MemberSlotId, pyrust_core::MemberSlotId)> {
    let old_root = effective_layout_root(Rc::clone(old));
    let new_root = effective_layout_root(Rc::clone(new));
    if Rc::ptr_eq(&old_root, &new_root) {
        return Vec::new();
    }

    let old_members = old_root
        .borrow()
        .attrs
        .iter()
        .filter_map(|(name, descriptor)| {
            pyrust_builtins::member_descriptor::as_member_descriptor_full(descriptor)
                .map(|info| (name.clone(), info.slot_id))
        })
        .collect::<Vec<_>>();
    let new_borrowed = new_root.borrow();
    old_members
        .into_iter()
        .filter_map(|(name, old_id)| {
            let descriptor = new_borrowed.attrs.get(&name)?;
            let new_id =
                pyrust_builtins::member_descriptor::as_member_descriptor_full(descriptor)?.slot_id;
            Some((old_id, new_id))
        })
        .collect()
}

/// CPython's `tp_name`-style display name for a class used in descriptor error
/// messages: `<module>.<qualname>`, dropping the module prefix when it is
/// `builtins` or absent (issue #2479).  `OrderedDict` → `collections.OrderedDict`.
pub(crate) fn class_descriptor_display_name(class: &Rc<RefCell<PyClass>>) -> String {
    let borrowed = class.borrow();
    let qualname = borrowed.qualname.clone();
    let module = borrowed
        .attrs
        .get("__module__")
        .and_then(|m| match m.kind() {
            ValueKind::Str(s) => Some(s.to_string()),
            _ => None,
        });
    match module {
        Some(m) if m != "builtins" && !m.is_empty() => format!("{m}.{qualname}"),
        _ => qualname,
    }
}

/// Returns the attrs `Rc` for `func`, initialising it lazily on first call.
///
/// Lazy init avoids two heap allocations per function definition for the common
/// case where no attrs are ever set.  Interior mutability (`RefCell`) allows
/// initialization through a shared `Rc<UserFunction>`.
fn func_attrs_rc(func: &UserFunction) -> Rc<RefCell<Value>> {
    let mut slot = func.attrs.borrow_mut();
    if slot.is_none() {
        let dict = Value::dict(PyDict::default());
        if is_method_wrapper_function(func) {
            // CPython `sm_init` / `cm_init` run `functools_wraps`, copying
            // these into the wrapper's own `__dict__` (issue #3816).
            let annotations = func.wrapped_func.as_ref().map_or_else(
                || func.annotations_value(),
                |inner| inner.annotations_value(),
            );
            for (key, value) in [
                ("__module__", func.module_value()),
                ("__name__", Value::string(func.effective_name())),
                ("__qualname__", Value::string(func.effective_qualname())),
                ("__doc__", func.doc.borrow().clone()),
                ("__annotations__", annotations),
            ] {
                let _ = dict.dict_insert(PyKey::str_from(key), value);
            }
        }
        *slot = Some(Rc::new(RefCell::new(dict)));
    }
    Rc::clone(slot.as_ref().unwrap())
}

/// Whether `func` is an exact `staticmethod` / `classmethod` object.
#[inline]
fn is_method_wrapper_function(func: &UserFunction) -> bool {
    matches!(
        func.kind,
        UserFunctionKind::StaticMethod | UserFunctionKind::ClassMethod
    )
}

/// The `functools.wraps` names a staticmethod / classmethod keeps in its own
/// `__dict__`.
#[inline]
fn is_method_wrapper_dict_name(name: &str) -> bool {
    matches!(
        name,
        "__module__" | "__name__" | "__qualname__" | "__doc__" | "__annotations__"
    )
}

/// Handle attribute lookup on a bound method for attributes that are shared
/// between `BoundMethod` and `ClassBoundMethod` (everything except `__func__`
/// and `__self__` which differ between the two variants).
///
/// Returns `Some(Ok(v))` when the attribute was found, `Some(Err(_))` if it
/// raised, or `None` to signal fall-through to the caller's error path.
fn bound_method_common_attr(
    function: &UserFunction,
    name: &str,
) -> Option<crate::error::Result<Value>> {
    // A method bound from a classmethod forwards to the function it wraps
    // (`method.__func__`), not to the classmethod object's own `__dict__`.
    if is_method_wrapper_function(function)
        && let Some(inner) = function.wrapped_func.as_ref()
    {
        return bound_method_common_attr(inner, name);
    }
    match name {
        "__name__" => Some(Ok(Value::string(function.effective_name()))),
        "__qualname__" => Some(Ok(Value::string(function.effective_qualname()))),
        "__module__" => Some(Ok(function.module_value())),
        "__doc__" => Some(Ok(function.doc.borrow().clone())),
        "__dict__" => {
            let attrs_rc = func_attrs_rc(function);
            Some(Ok(attrs_rc.borrow().clone()))
        }
        "__annotations__" => Some(Ok(function.annotations_value())),
        "__defaults__" => {
            // #2395: positional defaults tuple (or per-object override), `None`
            // when none exist — CPython's `f.__defaults__` semantics.
            Some(Ok(function.defaults_value()))
        }
        "__kwdefaults__" => {
            // #2395: keyword-only defaults dict (or per-object override), `None`
            // when none exist — CPython's `f.__kwdefaults__` semantics.
            Some(Ok(function.kwdefaults_value()))
        }
        // `method.__getattr__` forwards to `__func__`, so a bound method
        // reports the (possibly classmethod-wrapped) function's PEP 695 tuple.
        "__type_params__" => Some(Ok(function.type_params_value())),
        _ => {
            // Arbitrary dynamic attrs delegate to the underlying function.
            // Short-circuit without initialising if no attrs set yet.
            if let Some(rc) = function.attrs.borrow().as_ref().map(Rc::clone)
                && let Some(v) = rc
                    .borrow()
                    .as_dict()
                    .and_then(|d| d.get(&StrKey(name)).cloned())
            {
                return Some(Ok(v));
            }
            None
        }
    }
}

/// Reject `obj.name = value` on a dict-less `__slots__` instance when `name`
/// has no live member descriptor to receive it.
///
/// A slot whose member descriptor is installed is written by the
/// data-descriptor step before this runs.  Arriving here means the name is not
/// a slot, or class mutation replaced its descriptor with a plain class
/// attribute (`Cls.a = 5`).  With no instance `__dict__` to shadow it,
/// CPython reports the class attribute as read-only, or the name as absent.
fn reject_dictless_slot_write(
    class: &Rc<RefCell<PyClass>>,
    instance: &Rc<RefCell<PyInstance>>,
    name: &str,
) -> Result<()> {
    if class.borrow().slots.is_none()
        || mro_slot_allows(class, "__dict__")
        || mro_has_unslotted_ancestor(class)
    {
        return Ok(());
    }
    let shadowed = lookup_class_attr(class, name).is_some();
    if !shadowed && mro_slot_allows(class, name) {
        return Ok(());
    }
    let class_name = pyrust_core::error_type_name(&Value::py_instance(Rc::clone(instance)));
    Err(if shadowed {
        pyrust_core::py_err!(
            "AttributeError",
            "'{class_name}' object attribute '{name}' is read-only"
        )
    } else {
        pyrust_core::py_err!(
            "AttributeError",
            "'{class_name}' object has no attribute '{name}'"
        )
    })
}
