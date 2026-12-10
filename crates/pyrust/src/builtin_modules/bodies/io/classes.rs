//! The concrete `_io` classes (`FileIO`, the buffered classes,
//! `TextIOWrapper`, `IncrementalNewlineDecoder`): a registry of the class
//! objects each build of the `io` module publishes, so the native code can
//! create instances, test exact types (CPython's `Py_IS_TYPE` fast paths) and
//! check receivers without going through module attributes.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::builtin_modules::bz2::support::type_error;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, class_is_subclass_of, error_type_name_str};
use crate::value::{InstanceAttrs, PyClass, PyInstance, Value, ValueKind};

type ClassRc = Rc<RefCell<PyClass>>;

/// A concrete C class of `_io`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum IoClass {
    FileIO,
    BufferedReader,
    BufferedWriter,
    BufferedRandom,
    BufferedRWPair,
    TextIOWrapper,
    IncrementalNewlineDecoder,
}

impl IoClass {
    pub(super) const ALL: [IoClass; 7] = [
        IoClass::FileIO,
        IoClass::BufferedReader,
        IoClass::BufferedWriter,
        IoClass::BufferedRandom,
        IoClass::BufferedRWPair,
        IoClass::TextIOWrapper,
        IoClass::IncrementalNewlineDecoder,
    ];

    /// The attribute name in the `io` module.
    pub(super) fn name(self) -> &'static str {
        match self {
            IoClass::FileIO => "FileIO",
            IoClass::BufferedReader => "BufferedReader",
            IoClass::BufferedWriter => "BufferedWriter",
            IoClass::BufferedRandom => "BufferedRandom",
            IoClass::BufferedRWPair => "BufferedRWPair",
            IoClass::TextIOWrapper => "TextIOWrapper",
            IoClass::IncrementalNewlineDecoder => "IncrementalNewlineDecoder",
        }
    }

    /// The C type's `tp_name`.
    pub(super) fn tp_name(self) -> &'static str {
        match self {
            IoClass::FileIO => "_io.FileIO",
            IoClass::BufferedReader => "_io.BufferedReader",
            IoClass::BufferedWriter => "_io.BufferedWriter",
            IoClass::BufferedRandom => "_io.BufferedRandom",
            IoClass::BufferedRWPair => "_io.BufferedRWPair",
            IoClass::TextIOWrapper => "_io.TextIOWrapper",
            IoClass::IncrementalNewlineDecoder => "_io.IncrementalNewlineDecoder",
        }
    }
}

/// A published class: its kind, the class, and its `mutation_version` when
/// the `io` module finished building it.
type Registration = (IoClass, Weak<RefCell<PyClass>>, u64);

pyrust_core::gil_local! {
    /// The classes each [`IoClass`] is published as, newest last.
    static CLASSES: RefCell<Vec<Registration>> = const { RefCell::new(Vec::new()) };
}

/// Record `class` as the class implementing `kind` (see `prepare_module`).
pub(super) fn register(kind: IoClass, class: &ClassRc) {
    let version = class.borrow().mutation_version.get();
    CLASSES.with(|classes| {
        let mut classes = classes.borrow_mut();
        classes.retain(|(_, weak, _)| weak.strong_count() > 0);
        classes.push((kind, Rc::downgrade(class), version));
    });
}

/// The newest live class registered for `kind`.
fn registered(kind: IoClass) -> Option<ClassRc> {
    CLASSES.with(|classes| {
        classes
            .borrow()
            .iter()
            .rev()
            .filter(|(k, _, _)| *k == kind)
            .find_map(|(_, weak, _)| weak.upgrade())
    })
}

/// The class implementing `kind`, building the `io` module first when it
/// has not been imported yet.
pub(crate) fn class(interp: &mut Interpreter, kind: IoClass) -> Result<ClassRc> {
    if let Some(class) = registered(kind) {
        return Ok(class);
    }
    interp.load_module("io")?;
    registered(kind).ok_or_else(|| {
        crate::error::PyError::runtime(format!("io: class {} is not registered", kind.name()))
    })
}

fn class_of(value: &Value) -> Option<ClassRc> {
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let instance = instance.try_borrow().ok()?;
    Some(Rc::clone(&instance.class))
}

/// `Py_IS_TYPE(value, kind)`.
pub(crate) fn is_exact(value: &Value, kind: IoClass) -> bool {
    let Some(class) = class_of(value) else {
        return false;
    };
    CLASSES.with(|classes| {
        classes
            .borrow()
            .iter()
            .any(|(k, weak, _)| *k == kind && weak.as_ptr() == Rc::as_ptr(&class))
    })
}

/// `Py_IS_TYPE(value, kind)` for a class still as `io` built it, so its own
/// methods (`write`, `__next__`, ...) are the native ones.  CPython's types
/// are immutable; here an assignment to the class (which bumps its version)
/// turns the fast paths that rely on this off.
pub(crate) fn is_exact_unmodified(value: &Value, kind: IoClass) -> bool {
    let Some(class) = class_of(value) else {
        return false;
    };
    let Ok(version) = class.try_borrow().map(|class| class.mutation_version.get()) else {
        return false;
    };
    CLASSES.with(|classes| {
        classes.borrow().iter().any(|(k, weak, registered)| {
            *k == kind && weak.as_ptr() == Rc::as_ptr(&class) && *registered == version
        })
    })
}

/// The class `value` is an exact instance of, if that class is still as `io`
/// built it (see [`is_exact_unmodified`]).
pub(crate) fn exact_unmodified_kind(value: &Value) -> Option<IoClass> {
    let class = class_of(value)?;
    let version = class.try_borrow().ok()?.mutation_version.get();
    CLASSES.with(|classes| {
        classes
            .borrow()
            .iter()
            .find(|(_, weak, registered)| {
                weak.as_ptr() == Rc::as_ptr(&class) && *registered == version
            })
            .map(|(kind, _, _)| *kind)
    })
}

/// `isinstance(value, kind)`; an instance that is currently borrowed (its
/// own method is running) is accepted, as before the module is finalized.
pub(crate) fn is_instance(value: &Value, kind: IoClass) -> bool {
    let ValueKind::PyInstance(instance) = value.kind() else {
        return false;
    };
    let Ok(instance) = instance.try_borrow() else {
        return true;
    };
    let class = Rc::clone(&instance.class);
    drop(instance);
    CLASSES.with(|classes| {
        let classes = classes.borrow();
        let mut registered = classes
            .iter()
            .filter(|(k, _, _)| *k == kind)
            .filter_map(|(_, weak, _)| weak.upgrade())
            .peekable();
        registered.peek().is_none()
            || registered
                .any(|base| Rc::ptr_eq(&base, &class) || class_is_subclass_of(&class, &base))
    })
}

/// `self` of a call to a method of `kind`, checked as a `method_descriptor`
/// checks it.
pub(super) fn receiver(args: &[ExpandedCallArg], kind: IoClass, name: &str) -> Result<Value> {
    let Some(first) = args.first().filter(|arg| arg.name.is_none()) else {
        return Err(type_error(format!(
            "unbound method {}.{name}() needs an argument",
            kind.name()
        )));
    };
    if !is_instance(&first.value, kind) {
        return Err(type_error(format!(
            "descriptor '{name}' for '{}' objects doesn't apply to a '{}' object",
            kind.tp_name(),
            error_type_name_str(&first.value)
        )));
    }
    Ok(first.value.clone())
}

/// A new, uninitialized instance of `class` (`tp_alloc`).
///
/// Every `_io` stream class inherits `IOBase.__del__`, so the instance is
/// counted as finalizable and the per-step safepoint is switched on: a
/// dead temporary holding it is then released (and the stream flushed and
/// closed by its finalizer) before the next instruction, as CPython's
/// reference counting does for `open(p, 'w').write(s)` (issue #4044).  The
/// count is given back when the instance is queued for its finalizer.
pub(super) fn bare_instance(interp: &mut Interpreter, class: &ClassRc) -> Value {
    interp.arm_finalizers();
    interp.note_possible_finalizable_instance(class);
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs: InstanceAttrs::new(),
    })))
}

/// `Py_TYPE(value)->tp_name`: `_io.FileIO` for the C classes, the class name
/// for a subclass.
pub(super) fn tp_name_of(value: &Value) -> String {
    if let Some(class) = class_of(value)
        && let Ok(class) = class.try_borrow()
    {
        return match class.error_name {
            Some(name) => name.to_string(),
            None => class.name.to_string(),
        };
    }
    error_type_name_str(value).into_owned()
}

/// Assigning or deleting a `READONLY` member (`raw`, `buffer`, ...).
pub(super) fn readonly_member() -> Result<Value> {
    Err(crate::error::PyError::named(
        "AttributeError",
        "readonly attribute".to_string(),
    ))
}

/// Deleting a numeric member (`FileIO._blksize`).
pub(super) fn cannot_delete_member() -> Result<Value> {
    Err(type_error("can't delete numeric/char attribute"))
}
