//! Native field descriptors of the descriptor types (issue #3816).
//!
//! CPython's `property`, `staticmethod`, `classmethod` and `super` expose
//! their C struct fields through `member_descriptor` (`property.fget`,
//! `staticmethod.__func__`, `super.__thisclass__`, …) and `getset_descriptor`
//! (`property.__isabstractmethod__`, …) objects stored in the type's
//! `__dict__`.  These descriptors are what a Python subclass instance
//! (`class MyProp(property)`) resolves those attributes through, so they read
//! the field from the instance's native backing value.
//!
//! The objects here carry only presentation and identity; the interpreter's
//! descriptor protocol owns the receiver check and the field read.

use std::any::Any;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

use pyrust_core::{BuiltinState, BuiltinTypeOps, PyClass, Value, ValueKind, builtin_ops_is};

/// Which CPython descriptor type presents the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeFieldKind {
    /// A `PyMemberDef` field: `<member 'fget' of 'property' objects>`.
    Member,
    /// A `PyGetSetDef` field: `<attribute '__isabstractmethod__' of 'property' objects>`.
    Getset,
}

struct NativeFieldDescriptorState {
    attr_name: &'static str,
    owner_name: &'static str,
    doc: Option<&'static str>,
    owner: Weak<RefCell<PyClass>>,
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
        match self.kind {
            NativeFieldKind::Member => {
                format!("<member '{}' of '{}' objects>", s.attr_name, s.owner_name)
            }
            NativeFieldKind::Getset => {
                format!(
                    "<attribute '{}' of '{}' objects>",
                    s.attr_name, s.owner_name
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
            "__qualname__" => Some(Value::string(format!("{}.{}", s.owner_name, s.attr_name))),
            "__objclass__" => s.owner.upgrade().map(Value::py_class),
            "__doc__" => Some(s.doc.map_or_else(Value::none, Value::string)),
            _ => None,
        }
    }
}

/// Construct the descriptor for field `attr_name` of the native type `owner`.
pub fn native_field_descriptor(
    kind: NativeFieldKind,
    attr_name: &'static str,
    owner_name: &'static str,
    owner: &Rc<RefCell<PyClass>>,
    doc: Option<&'static str>,
) -> Value {
    let state: Box<dyn Any> = Box::new(NativeFieldDescriptorState {
        attr_name,
        owner_name,
        doc,
        owner: Rc::downgrade(owner),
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
        attr_name: s.attr_name,
        owner_name: s.owner_name,
    })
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
                attr_name: "__thisclass__",
                owner_name: "super",
            })
        );
        assert!(!is_native_field_descriptor(&Value::int(1)));
        assert!(as_native_field_descriptor(&Value::none()).is_none());
    }
}
