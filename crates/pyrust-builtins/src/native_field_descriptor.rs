//! Native field descriptors of built-in types (issues #3816, #3860).
//!
//! CPython exposes C struct fields of built-in types — descriptor types
//! (`property`, `staticmethod`, `classmethod`, `super`), value types (`range`,
//! `slice`, `complex`), and built-in exceptions (`BaseException`, `OSError`,
//! `SyntaxError`, …) — through `member_descriptor` and `getset_descriptor`
//! objects stored in each type's `__dict__`.
//!
//! The objects here carry only presentation, domain classification, and owner
//! identity; the interpreter's descriptor protocol owns the receiver check and
//! the field read/write/delete semantics.

use std::any::Any;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

use pyrust_core::{
    BuiltinState, BuiltinTypeOps, PyClass, Result, Value, ValueKind, builtin_ops_is,
};

/// Native getter callback for a custom native field descriptor.
pub type NativeFieldGetterFn = fn(&Value) -> Result<Value>;
/// Native setter/deleter callback (`Some(val)` for `__set__`, `None` for `__delete__`).
pub type NativeFieldSetterFn = fn(&Value, Option<Value>) -> Result<()>;

/// Which CPython descriptor type presents the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeFieldKind {
    /// A `PyMemberDef` field: `<member 'fget' of 'property' objects>`.
    Member,
    /// A `PyGetSetDef` field: `<attribute '__isabstractmethod__' of 'property' objects>`.
    Getset,
}

/// Which native runtime domain owns the backing storage of this field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeFieldDomain {
    /// Descriptor types (`property`, `staticmethod`, `classmethod`, `super`).
    DescriptorType,
    /// `range` (`start`, `stop`, `step`).
    Range,
    /// `slice` (`start`, `stop`, `step`).
    Slice,
    /// `complex` (`real`, `imag`).
    Complex,
    /// Built-in exception classes (`BaseException` and subclasses).
    Exception,
    /// `memoryview` (`obj`, `nbytes`, `readonly`, …).
    MemoryView,
    /// `types.CodeType` (`co_name`, `co_varnames`, …).
    Code,
    /// `types.FrameType` (`f_back`, `f_code`, `f_lineno`, …).
    Frame,
    /// `types.TracebackType` (`tb_frame`, `tb_lasti`, `tb_next`, `tb_lineno`).
    Traceback,
    /// `types.GeneratorType` (`gi_*`, `__name__`, `__qualname__`).
    Generator,
    /// `types.CoroutineType` (`cr_*`, `__name__`, `__qualname__`).
    Coroutine,
    /// `types.AsyncGeneratorType` (`ag_*`, `__name__`, `__qualname__`).
    AsyncGenerator,
    /// `types.CellType` (`cell_contents`).
    Cell,
    /// `type` (`__name__`, `__qualname__`, `__bases__`, `__base__`, `__mro__`,
    /// `__module__`, `__abstractmethods__`, `__dict__`, `__doc__`,
    /// `__text_signature__`, `__annotations__`, `__type_params__`,
    /// `__basicsize__`, `__itemsize__`, `__dictoffset__`, `__weakrefoffset__`,
    /// `__flags__`).
    Type,
    /// `types.FunctionType` (`__code__`, `__globals__`, `__closure__`,
    /// `__defaults__`, `__kwdefaults__`, `__annotations__`, `__dict__`,
    /// `__name__`, `__qualname__`, `__module__`, `__doc__`, `__type_params__`,
    /// `__builtins__`).
    Function,
    /// `types.MethodType` (`__func__`, `__self__`, `__doc__`).
    Method,
    /// `types.MethodDescriptorType` (`__objclass__`, `__name__`, `__qualname__`,
    /// `__doc__`, `__text_signature__`).
    MethodDescriptor,
    /// `types.MemberDescriptorType` (`__objclass__`, `__name__`, `__qualname__`,
    /// `__doc__`).
    MemberDescriptor,
    /// `types.GetSetDescriptorType` (`__objclass__`, `__name__`, `__qualname__`,
    /// `__doc__`).
    GetSetDescriptor,
    /// `types.WrapperDescriptorType` (`__objclass__`, `__name__`, `__qualname__`,
    /// `__doc__`, `__text_signature__`).
    WrapperDescriptor,
    /// `types.ClassMethodDescriptorType` (`__objclass__`, `__name__`,
    /// `__qualname__`, `__doc__`, `__text_signature__`).
    ClassMethodDescriptor,
    /// `types.MethodWrapperType` (`__self__`, `__doc__`, `__name__`,
    /// `__qualname__`, `__objclass__`, `__text_signature__`).
    MethodWrapper,
    /// `types.BuiltinFunctionType` (`__module__`, `__doc__`, `__name__`,
    /// `__qualname__`, `__self__`, `__text_signature__`).
    BuiltinFunctionOrMethod,
    /// `types.ModuleType` (`__dict__`, `__annotations__`).
    Module,
    /// `types.SimpleNamespace` (`__dict__`).
    SimpleNamespace,
    /// Heap-class instance layout descriptors (`__dict__`, `__weakref__`)
    /// installed on user-defined classes and `ExceptionGroup`.
    InstanceLayout,
    /// `types.GenericAlias` (`__origin__`, `__args__`, `__unpacked__`,
    /// `__parameters__`, `__typing_unpacked_tuple_args__`).
    GenericAlias,
    /// `types.UnionType` (`__args__`, `__parameters__`).
    UnionType,
    /// CPython-compatible `structseq` named-tuple types (`time.struct_time`,
    /// `os.stat_result`, `os.terminal_size`, `sys.version_info`, …).
    StructSeq,
    /// Native stdlib class field backed by Rust getter/setter callbacks
    /// (e.g. `xml.etree.ElementTree.Element.{tag,attrib,text,tail}`).
    Custom,
}

/// Static declaration of one native field for provider-owned class metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeFieldSpec {
    pub kind: NativeFieldKind,
    pub domain: NativeFieldDomain,
    pub attr_name: &'static str,
    pub doc: Option<&'static str>,
}

impl NativeFieldSpec {
    pub const fn member(
        domain: NativeFieldDomain,
        attr_name: &'static str,
        doc: Option<&'static str>,
    ) -> Self {
        Self {
            kind: NativeFieldKind::Member,
            domain,
            attr_name,
            doc,
        }
    }

    pub const fn getset(
        domain: NativeFieldDomain,
        attr_name: &'static str,
        doc: Option<&'static str>,
    ) -> Self {
        Self {
            kind: NativeFieldKind::Getset,
            domain,
            attr_name,
            doc,
        }
    }
}

struct NativeFieldDescriptorState {
    domain: NativeFieldDomain,
    attr_name: &'static str,
    owner_name: &'static str,
    doc: Option<&'static str>,
    owner: Weak<RefCell<PyClass>>,
    getter: Option<NativeFieldGetterFn>,
    setter: Option<NativeFieldSetterFn>,
}

/// `BuiltinTypeOps` for both presentations; `kind` picks the type name.
pub struct NativeFieldDescriptorOps {
    kind: NativeFieldKind,
}

pub const NATIVE_MEMBER_OPS: &NativeFieldDescriptorOps = &NativeFieldDescriptorOps {
    kind: NativeFieldKind::Member,
};
pub const NATIVE_GETSET_OPS: &NativeFieldDescriptorOps = &NativeFieldDescriptorOps {
    kind: NativeFieldKind::Getset,
};

impl NativeFieldDescriptorOps {
    const fn shared(&self) -> &'static NativeFieldDescriptorOps {
        match self.kind {
            NativeFieldKind::Member => NATIVE_MEMBER_OPS,
            NativeFieldKind::Getset => NATIVE_GETSET_OPS,
        }
    }
}

impl BuiltinTypeOps for NativeFieldDescriptorOps {
    fn type_name(&self) -> &'static str {
        match self.kind {
            NativeFieldKind::Member => crate::member_descriptor::MEMBER_DESCRIPTOR_TYPE_NAME,
            NativeFieldKind::Getset => crate::numeric_attrs_descriptor::GETSET_TYPE_NAME,
        }
    }

    /// Descriptors hash and compare by identity (`object.__hash__`).
    fn eq(&self, state: &BuiltinState, other: &Value) -> bool {
        matches!(
            other.kind(),
            ValueKind::BuiltinObject { state: other, .. } if Rc::ptr_eq(state, other)
        )
    }

    fn hash(&self, state: &BuiltinState) -> Option<u64> {
        Some(Rc::as_ptr(state) as *const () as usize as u64)
    }

    fn to_key(&self, state: &BuiltinState) -> Option<pyrust_core::PyKey> {
        let hash = self.hash(state)?;
        let value = Value::builtin_object_shared(self.shared(), state.clone());
        Some(pyrust_core::PyKey::Object { hash, value })
    }

    fn repr(&self, state: &BuiltinState) -> String {
        let borrow = state.borrow();
        let Some(s) = borrow.downcast_ref::<NativeFieldDescriptorState>() else {
            return String::from("<native field descriptor>");
        };
        let owner_display: std::borrow::Cow<'static, str> = if !s.owner_name.is_empty() {
            std::borrow::Cow::Borrowed(s.owner_name)
        } else {
            s.owner
                .upgrade()
                .map(|cls| std::borrow::Cow::Owned(cls.borrow().name.clone()))
                .unwrap_or(std::borrow::Cow::Borrowed("?"))
        };
        match self.kind {
            NativeFieldKind::Member => {
                format!("<member '{}' of '{}' objects>", s.attr_name, owner_display)
            }
            NativeFieldKind::Getset => {
                format!(
                    "<attribute '{}' of '{}' objects>",
                    s.attr_name, owner_display
                )
            }
        }
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn has_method(&self, name: &str) -> bool {
        matches!(name, "__get__" | "__set__" | "__delete__")
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<NativeFieldDescriptorState>()?;
        match name {
            "__name__" => Some(Value::string(s.attr_name)),
            "__qualname__" => {
                let owner_qual = s
                    .owner
                    .upgrade()
                    .map(|cls| cls.borrow().qualname.clone())
                    .unwrap_or_else(|| {
                        s.owner_name
                            .rsplit('.')
                            .next()
                            .unwrap_or(s.owner_name)
                            .to_string()
                    });
                Some(Value::string(format!("{owner_qual}.{}", s.attr_name)))
            }
            "__objclass__" => s.owner.upgrade().map(Value::py_class),
            "__doc__" => Some(s.doc.map_or_else(Value::none, Value::string)),
            _ => None,
        }
    }
}

/// Construct the descriptor for field `attr_name` of the descriptor type `owner`.
pub fn native_field_descriptor(
    kind: NativeFieldKind,
    attr_name: &'static str,
    owner_name: &'static str,
    owner: &Rc<RefCell<PyClass>>,
    doc: Option<&'static str>,
) -> Value {
    native_field_descriptor_in_domain(
        kind,
        NativeFieldDomain::DescriptorType,
        attr_name,
        owner_name,
        owner,
        doc,
    )
}

/// Construct a native field descriptor belonging to an explicit runtime domain.
pub fn native_field_descriptor_in_domain(
    kind: NativeFieldKind,
    domain: NativeFieldDomain,
    attr_name: &'static str,
    owner_name: &'static str,
    owner: &Rc<RefCell<PyClass>>,
    doc: Option<&'static str>,
) -> Value {
    let state: Box<dyn Any> = Box::new(NativeFieldDescriptorState {
        domain,
        attr_name,
        owner_name,
        doc,
        owner: Rc::downgrade(owner),
        getter: None,
        setter: None,
    });
    let ops = match kind {
        NativeFieldKind::Member => NATIVE_MEMBER_OPS,
        NativeFieldKind::Getset => NATIVE_GETSET_OPS,
    };
    Value::builtin_object(ops, state)
}

/// Construct a native field descriptor backed by explicit Rust getter/setter callbacks.
pub fn custom_native_field_descriptor(
    kind: NativeFieldKind,
    attr_name: &'static str,
    owner_name: &'static str,
    owner: &Rc<RefCell<PyClass>>,
    doc: Option<&'static str>,
    getter: NativeFieldGetterFn,
    setter: Option<NativeFieldSetterFn>,
) -> Value {
    let state: Box<dyn Any> = Box::new(NativeFieldDescriptorState {
        domain: NativeFieldDomain::Custom,
        attr_name,
        owner_name,
        doc,
        owner: Rc::downgrade(owner),
        getter: Some(getter),
        setter,
    });
    let ops = match kind {
        NativeFieldKind::Member => NATIVE_MEMBER_OPS,
        NativeFieldKind::Getset => NATIVE_GETSET_OPS,
    };
    Value::builtin_object(ops, state)
}

/// What the descriptor protocol needs from a native field descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeFieldInfo {
    pub kind: NativeFieldKind,
    pub domain: NativeFieldDomain,
    pub attr_name: &'static str,
    pub owner_name: &'static str,
}

/// Cheap type check: only compares the ops type id.
#[inline]
pub fn is_native_field_descriptor(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::BuiltinObject { ops, .. } if builtin_ops_is::<NativeFieldDescriptorOps>(ops)
    )
}

/// The field a native field descriptor exposes, or `None` for any other value.
pub fn as_native_field_descriptor(value: &Value) -> Option<NativeFieldInfo> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !builtin_ops_is::<NativeFieldDescriptorOps>(ops) {
        return None;
    }
    let kind = if ops.type_name() == crate::member_descriptor::MEMBER_DESCRIPTOR_TYPE_NAME {
        NativeFieldKind::Member
    } else {
        NativeFieldKind::Getset
    };
    let borrow = state.borrow();
    let s = borrow.downcast_ref::<NativeFieldDescriptorState>()?;
    Some(NativeFieldInfo {
        kind,
        domain: s.domain,
        attr_name: s.attr_name,
        owner_name: s.owner_name,
    })
}

/// Upgrade and return the owning `PyClass` of a native field descriptor, if alive.
pub fn native_field_owner_class(value: &Value) -> Option<Rc<RefCell<PyClass>>> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !builtin_ops_is::<NativeFieldDescriptorOps>(ops) {
        return None;
    }
    let borrow = state.borrow();
    let s = borrow.downcast_ref::<NativeFieldDescriptorState>()?;
    s.owner.upgrade()
}

/// Display name for the owning class of a native field descriptor: returns
/// `info.owner_name` when static, or falls back to the live owner class's
/// `__name__` for dynamically-created user classes.
pub fn native_field_owner_display_name(
    value: &Value,
    info: &NativeFieldInfo,
) -> std::borrow::Cow<'static, str> {
    if !info.owner_name.is_empty() {
        return std::borrow::Cow::Borrowed(info.owner_name);
    }
    native_field_owner_class(value)
        .map(|cls| std::borrow::Cow::Owned(cls.borrow().name.clone()))
        .unwrap_or(std::borrow::Cow::Borrowed("?"))
}

/// Return the optional `(getter, setter)` callbacks of a `Custom` native field descriptor.
pub fn native_field_callbacks(
    value: &Value,
) -> Option<(Option<NativeFieldGetterFn>, Option<NativeFieldSetterFn>)> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !builtin_ops_is::<NativeFieldDescriptorOps>(ops) {
        return None;
    }
    let borrow = state.borrow();
    let s = borrow.downcast_ref::<NativeFieldDescriptorState>()?;
    Some((s.getter, s.setter))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner() -> Rc<RefCell<PyClass>> {
        Rc::new(RefCell::new(PyClass::new(
            "property",
            "property",
            None,
            indexmap::IndexMap::new(),
        )))
    }

    #[test]
    fn member_and_getset_present_like_cpython() {
        let owner = owner();
        let member =
            native_field_descriptor(NativeFieldKind::Member, "fget", "property", &owner, None);
        let getset = native_field_descriptor(
            NativeFieldKind::Getset,
            "__isabstractmethod__",
            "property",
            &owner,
            None,
        );
        let ValueKind::BuiltinObject { ops, state } = member.kind() else {
            panic!("member descriptor is a builtin object");
        };
        assert_eq!(ops.type_name(), "member_descriptor");
        assert_eq!(ops.repr(state), "<member 'fget' of 'property' objects>");
        let ValueKind::BuiltinObject { ops, state } = getset.kind() else {
            panic!("getset descriptor is a builtin object");
        };
        assert_eq!(ops.type_name(), "getset_descriptor");
        assert_eq!(
            ops.repr(state),
            "<attribute '__isabstractmethod__' of 'property' objects>"
        );
    }

    #[test]
    fn info_round_trips_and_rejects_other_values() {
        let owner = owner();
        let member = native_field_descriptor(
            NativeFieldKind::Member,
            "__thisclass__",
            "super",
            &owner,
            Some("the class invoking super()"),
        );
        assert!(is_native_field_descriptor(&member));
        assert_eq!(
            as_native_field_descriptor(&member),
            Some(NativeFieldInfo {
                kind: NativeFieldKind::Member,
                domain: NativeFieldDomain::DescriptorType,
                attr_name: "__thisclass__",
                owner_name: "super",
            })
        );
        assert!(!is_native_field_descriptor(&Value::int(1)));
        assert!(as_native_field_descriptor(&Value::none()).is_none());
    }
}
