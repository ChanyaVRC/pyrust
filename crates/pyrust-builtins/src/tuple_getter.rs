//! Typed identity for tuple item descriptors (a class attribute that reads
//! `instance[index]` straight from a `tuple` subclass's storage, CPython's
//! `_collections._tuplegetter`).
//!
//! The standard-library provider registers each descriptor class generation
//! and records every descriptor's index in a hidden instance slot. The
//! interpreter consumes only this typed surface (to cache attribute reads),
//! never presentation metadata or an exact class name.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use pyrust_core::{PyClass, Value, ValueKind};

/// Hidden instance slot holding a descriptor's tuple index.
pub const INDEX_SLOT: &str = "__pyrust_tuple_item_index__";

// Thread-local justification:
// (a) Why `thread_local!`: stores `!Send` `Weak<RefCell<PyClass>>` identities
//     of the tuple item descriptor class for each provider generation.
// (b) Multi-interpreter / multi-threaded impact: weak entries are pruned on
//     registration and compared by allocation, so interpreters on one thread
//     stay isolated; separate threads are fully isolated.
pyrust_core::gil_local! {
    static CLASSES: RefCell<Vec<Weak<RefCell<PyClass>>>> = const { RefCell::new(Vec::new()) };
}

/// Register one descriptor class generation (idempotent, weak).
pub fn register_class(class: &Rc<RefCell<PyClass>>) {
    CLASSES.with(|classes| {
        let mut classes = classes.borrow_mut();
        classes.retain(|registered| registered.strong_count() > 0);
        if classes
            .iter()
            .any(|registered| registered.as_ptr() == Rc::as_ptr(class))
        {
            return;
        }
        classes.push(Rc::downgrade(class));
    });
}

fn is_class(class: &Rc<RefCell<PyClass>>) -> bool {
    CLASSES.with(|classes| {
        classes
            .borrow()
            .iter()
            .any(|registered| registered.as_ptr() == Rc::as_ptr(class))
    })
}

/// The tuple index `value` reads when it is a registered tuple item
/// descriptor with a non-negative index.
pub fn index_of(value: &Value) -> Option<usize> {
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let instance = instance.borrow();
    if !is_class(&instance.class) {
        return None;
    }
    match instance.attrs.get_slot(INDEX_SLOT).map(Value::kind) {
        Some(ValueKind::Int(index)) => usize::try_from(index).ok(),
        _ => None,
    }
}

/// `obj[index]` from the storage of a `tuple` or `tuple`-subclass instance,
/// or `None` when `obj` is not one or the index is out of range.
pub fn tuple_item(obj: &Value, index: usize) -> Option<Value> {
    match obj.kind() {
        ValueKind::Tuple(items) => items.get(index).cloned(),
        ValueKind::PyInstance(instance) => {
            let instance = instance.borrow();
            match instance.attrs.builtin_data().map(Value::kind) {
                Some(ValueKind::Tuple(items)) => items.get(index).cloned(),
                _ => None,
            }
        }
        _ => None,
    }
}
