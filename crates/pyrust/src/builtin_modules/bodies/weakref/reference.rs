//! `weakref.ref` (`ReferenceType`) and `KeyedRef`: the native weak handle
//! behind every reference and proxy object (`Objects/weakrefobject.c`).
//!
//! A reference is an ordinary `PyInstance` of its class carrying a
//! [`RefState`] in its native-state slot. The handle is registered in
//! `pyrust_core`'s per-thread weakref registry, which clears it (and queues
//! its callback) the moment the referent's last strong reference goes away.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use pyrust_core::{CanonicalClassTag, GcTraverse, GcVisitor, WeakTarget};

use super::args::{Sig, bind, no_keywords, receiver, unpack_tuple};
use super::support::{
    ClassRc, address, binop, classes, getattr_opt, hash, is_subclass, new_instance, tp_name,
    type_error,
};
use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state::{
    NativeGcTraverse, set_native_state_traced, try_with_native_state,
};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, class_supports_weakref};
use crate::value::{Value, ValueKind};

/// Whether a handle is a `ref` (or subclass) or a `proxy`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RefKind {
    Ref,
    Proxy,
}

/// The `__slots__` of the pure-Python `ref` subclasses of `Lib/weakref.py`:
/// `KeyedRef.key` and `WeakMethod`'s `_func_ref` / `_meth_type` / `_alive`.
#[derive(Default)]
pub(super) struct ExtraSlots {
    pub(super) key: Option<Value>,
    pub(super) func_ref: Option<Value>,
    pub(super) meth_type: Option<Value>,
    pub(super) method_alive: Option<Value>,
    /// `type(meth)` as `WeakMethod.__new__` saw it when `meth` was a plain
    /// bound method: while `_meth_type` is still that type the method is
    /// rebuilt natively (pyrust's `types.MethodType` cannot be called).
    pub(super) native_method_type: Option<Value>,
}

/// The native state of a reference or proxy object.
pub(super) struct RefState {
    target: WeakTarget,
    target_addr: usize,
    handle_id: u64,
    /// Cleared by the registry when the referent dies.
    alive: Rc<Cell<bool>>,
    /// Taken by the registry when the referent dies.
    callback: Rc<RefCell<Option<Value>>>,
    /// `wr_hash`: the referent's hash, once computed.
    hash: Cell<Option<i64>>,
    pub(super) kind: RefKind,
    pub(super) slots: RefCell<ExtraSlots>,
}

impl RefState {
    /// The referent, or `None` once it has died.
    #[inline]
    pub(super) fn referent(&self) -> Option<Value> {
        if !self.alive.get() {
            return None;
        }
        self.target.upgrade()
    }
}

impl Drop for RefState {
    fn drop(&mut self) {
        if self.alive.get() {
            pyrust_core::unregister_weakref(self.target_addr, self.handle_id);
        }
    }
}

impl NativeGcTraverse for RefState {
    fn gc_traverse(&self, visitor: &mut GcVisitor<'_>) -> GcTraverse {
        let mut outcome = GcTraverse::Complete;
        match self.callback.try_borrow() {
            Ok(cb) => {
                if let Some(val) = cb.as_ref() {
                    visitor.value(val);
                }
            }
            Err(_) => outcome = GcTraverse::Opaque,
        }
        match self.slots.try_borrow() {
            Ok(slots) => {
                for val in [
                    &slots.key,
                    &slots.func_ref,
                    &slots.meth_type,
                    &slots.method_alive,
                    &slots.native_method_type,
                ]
                .into_iter()
                .flatten()
                {
                    visitor.value(val);
                }
            }
            Err(_) => outcome = GcTraverse::Opaque,
        }
        outcome
    }

    fn gc_clear(&mut self) {
        let detached = self
            .slots
            .try_borrow_mut()
            .ok()
            .map(|mut slots| std::mem::take(&mut *slots));
        drop(detached);
    }
}

/// Run `f` on the native state of a reference or proxy object.
#[inline]
pub(super) fn with_ref<R>(value: &Value, f: impl FnOnce(&RefState) -> R) -> Option<R> {
    try_with_native_state::<RefState, R>(value, f)
}

/// `PyWeakref_GET_OBJECT(value)`: `None` when `value` is not a reference,
/// `Some(None)` when its referent has died.
#[inline]
pub(super) fn referent_of(value: &Value) -> Option<Option<Value>> {
    with_ref(value, RefState::referent)
}

/// `wr()` for a known reference: the referent or Python `None`.
#[inline]
pub(super) fn deref(value: &Value) -> Value {
    referent_of(value).flatten().unwrap_or_else(Value::none)
}

/// The callback of a reference (`__callback__`), Python `None` when there is
/// none or it has already been cleared.
pub(super) fn callback_of(value: &Value) -> Option<Value> {
    with_ref(value, |s| {
        s.callback.borrow().clone().unwrap_or_else(Value::none)
    })
}

/// CPython 3.12's `_PyType_SUPPORTS_WEAKREFS` policy for `obj`.
pub(super) fn is_weakrefable(obj: &Value) -> bool {
    match obj.kind() {
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            class_supports_weakref(&class)
        }
        ValueKind::PyClass(_)
        | ValueKind::UserFunction(_)
        | ValueKind::BuiltinFunction(_)
        | ValueKind::Set(_)
        | ValueKind::PyModule(_)
        | ValueKind::BoundMethod { .. }
        | ValueKind::ClassBoundMethod { .. } => true,
        ValueKind::Generator(cell) => cell.kind() != pyrust_core::GeneratorKind::Iterator,
        ValueKind::BuiltinObject { ops, .. } => {
            ops.canonical_class_tag() == Some(CanonicalClassTag::Frozenset)
        }
        _ => false,
    }
}

/// `TypeError: cannot create weak reference to '<type>' object`.
pub(super) fn cannot_weakref(obj: &Value) -> PyError {
    type_error(format!(
        "cannot create weak reference to '{}' object",
        pyrust_core::error_type_name(obj)
    ))
}

/// Create and register a new handle of `class` to `obj`. `dedup` is the
/// registry's sharing kind: `1` for a basic `ref`, `2` for a basic proxy,
/// `0` for anything with a callback or of a subclass.
pub(super) fn create(
    interp: &mut Interpreter,
    class: &ClassRc,
    obj: &Value,
    callback: &Value,
    kind: RefKind,
    dedup: u8,
) -> Result<Value> {
    if !is_weakrefable(obj) {
        return Err(cannot_weakref(obj));
    }
    let Some((target, target_addr)) = WeakTarget::downgrade_value(obj) else {
        return Err(cannot_weakref(obj));
    };
    let instance = new_instance(class);
    let wrapper = match instance.kind() {
        ValueKind::PyInstance(rc) => Rc::downgrade(rc),
        _ => {
            return Err(PyError::runtime(
                "weakref: wrapper is not an instance".into(),
            ));
        }
    };
    let alive = Rc::new(Cell::new(true));
    let callback = Rc::new(RefCell::new(
        (!callback.is_none()).then(|| callback.clone()),
    ));
    let handle_id = pyrust_core::register_weakref(
        target_addr,
        dedup,
        wrapper,
        Rc::clone(&alive),
        Rc::clone(&callback),
    );
    interp.sync_vm_hooks_flags();
    set_native_state_traced(
        &instance,
        RefState {
            target,
            target_addr,
            handle_id,
            alive,
            callback,
            hash: Cell::new(None),
            kind,
            slots: RefCell::new(ExtraSlots::default()),
        },
    )?;
    Ok(instance)
}

/// `weakref___new__`: a reference of `class` to `obj`, sharing the existing
/// basic reference when `class` is exactly `ref` and there is no callback.
pub(super) fn new_reference(
    interp: &mut Interpreter,
    class: &ClassRc,
    obj: &Value,
    callback: &Value,
) -> Result<Value> {
    if !is_weakrefable(obj) {
        return Err(cannot_weakref(obj));
    }
    let exact = Rc::ptr_eq(class, &classes()?.reference);
    if exact && callback.is_none() {
        if let Some(addr) = pyrust_core::weakref_target_addr(obj)
            && let Some(existing) = pyrust_core::find_existing_plain_ref(addr, 1)
        {
            return Ok(existing);
        }
        return create(interp, class, obj, callback, RefKind::Ref, 1);
    }
    create(interp, class, obj, callback, RefKind::Ref, 0)
}

/// `ref(obj)` / `ref(obj, callback)` for the module's own callers.
pub(super) fn make_ref(interp: &mut Interpreter, obj: &Value, callback: &Value) -> Result<Value> {
    let class = classes()?.reference.clone();
    new_reference(interp, &class, obj, callback)
}

/// The class argument of a `__new__` (`tp_new_wrapper`'s checks).
pub(super) fn new_class_arg<'a>(
    args: &'a [ExpandedCallArg],
    owner: &ClassRc,
    owner_name: &str,
) -> Result<(ClassRc, &'a [ExpandedCallArg])> {
    let Some((first, rest)) = args.split_first() else {
        return Err(type_error(format!(
            "{owner_name}.__new__(): not enough arguments"
        )));
    };
    let ValueKind::PyClass(class) = first.value.kind() else {
        return Err(type_error(format!(
            "{owner_name}.__new__(X): X is not a type object ({})",
            pyrust_core::error_type_name(&first.value)
        )));
    };
    if !is_subclass(class, owner) {
        let name = class.borrow().name.clone();
        return Err(type_error(format!(
            "{owner_name}.__new__({name}): {name} is not a subtype of {owner_name}"
        )));
    }
    Ok((Rc::clone(class), rest))
}

/// `ReferenceType.__new__(type, ob, callback=None)`.
pub(super) fn ref_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let owner = classes()?.reference.clone();
    let (class, rest) = new_class_arg(args, &owner, "weakref.ReferenceType")?;
    let values = unpack_tuple("__new__", rest, 1, 2)?;
    let callback = values.get(1).cloned().unwrap_or_else(Value::none);
    new_reference(interp, &class, &values[0], &callback)
}

/// `ReferenceType.__init__(self, ob, callback=None)`.
pub(super) fn ref_init(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, rest) = receiver(args, "__init__")?;
    no_keywords("ref", rest)?;
    unpack_tuple("__init__", rest, 1, 2)?;
    Ok(Value::none())
}

fn descriptor_error(name: &str, value: &Value) -> PyError {
    type_error(format!(
        "descriptor '{name}' requires a 'weakref.ReferenceType' object but received a '{}'",
        pyrust_core::error_type_name(value)
    ))
}

/// `ReferenceType.__call__(self)`.
pub(super) fn ref_call(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "__call__")?;
    no_keywords("weakref", rest)?;
    if !rest.is_empty() {
        return Err(type_error(format!(
            "weakref expected 0 arguments, got {}",
            rest.len()
        )));
    }
    referent_of(this)
        .map(|obj| obj.unwrap_or_else(Value::none))
        .ok_or_else(|| descriptor_error("__call__", this))
}

/// `ReferenceType.__hash__(self)`: the referent's hash, cached on first use.
pub(super) fn ref_hash_value(interp: &mut Interpreter, this: &Value) -> Result<i64> {
    let (cached, obj) = with_ref(this, |s| (s.hash.get(), s.referent()))
        .ok_or_else(|| descriptor_error("__hash__", this))?;
    if let Some(h) = cached {
        return Ok(h);
    }
    let Some(obj) = obj else {
        return Err(type_error("weak object has gone away"));
    };
    let h = hash(interp, &obj)?;
    with_ref(this, |s| s.hash.set(Some(h)));
    Ok(h)
}

/// `ReferenceType.__hash__(self)`.
pub(super) fn ref_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "__hash__")?;
    super::args::exact_positional(rest, 0, "__hash__")?;
    ref_hash_value(interp, this).map(Value::int)
}

/// `weakref_richcompare`: `==` / `!=` compare live referents, a dead
/// reference only equals itself; ordering is not supported.
pub(super) fn ref_richcompare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: BinaryOp,
) -> Result<Value> {
    let (this, rest) = receiver(args, "__eq__")?;
    let values = super::args::exact_positional(rest, 1, "__eq__")?;
    let other = &values[0];
    if !matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
        return Ok(Value::not_implemented());
    }
    let (Some(a), Some(b)) = (referent_of(this), referent_of(other)) else {
        return Ok(Value::not_implemented());
    };
    match (a, b) {
        (Some(a), Some(b)) => binop(interp, &a, op, &b),
        _ => {
            let same = this.is_identical_to(other);
            Ok(Value::bool_(if op == BinaryOp::Eq { same } else { !same }))
        }
    }
}

/// The `__name__` CPython's `weakref_repr` / `finalize.__repr__` shows: a
/// `str` attribute of the referent, if any.
fn referent_name(interp: &mut Interpreter, obj: &Value) -> Result<Option<String>> {
    let name = getattr_opt(interp, obj, "__name__")?;
    Ok(name.and_then(|n| n.as_str().map(str::to_string)))
}

/// `ReferenceType.__repr__(self)`.
pub(super) fn ref_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args, "__repr__")?;
    let obj = referent_of(this).ok_or_else(|| descriptor_error("__repr__", this))?;
    let me = address(this);
    let Some(obj) = obj else {
        return Ok(Value::string(format!("<weakref at {me}; dead>")));
    };
    let name = referent_name(interp, &obj)?;
    let text = match name {
        Some(name) => format!(
            "<weakref at {me}; to '{}' at {} ({name})>",
            tp_name(&obj),
            address(&obj)
        ),
        None => format!(
            "<weakref at {me}; to '{}' at {}>",
            tp_name(&obj),
            address(&obj)
        ),
    };
    Ok(Value::string(text))
}

/// `ReferenceType.__callback__`.
pub(super) fn ref_callback(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args, "__callback__")?;
    callback_of(this).ok_or_else(|| descriptor_error("__callback__", this))
}

// ---------------------------------------------------------------------------
// KeyedRef
// ---------------------------------------------------------------------------

const KEYED_NEW: Sig = Sig {
    qualname: "KeyedRef.__new__",
    params: &["type", "ob", "callback", "key"],
    posonly: 0,
    defaults: 0,
    var_pos: false,
    var_kw: false,
};

const KEYED_INIT: Sig = Sig {
    qualname: "KeyedRef.__init__",
    params: &["self", "ob", "callback", "key"],
    posonly: 0,
    defaults: 0,
    var_pos: false,
    var_kw: false,
};

/// `KeyedRef.__new__(type, ob, callback, key)`.
pub(super) fn keyed_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&KEYED_NEW, args)?;
    let class = bound.req(0);
    let obj = bound.req(1);
    let callback = bound.req(2);
    let key = bound.req(3);
    let owner = classes()?.reference.clone();
    let (class, _) = new_class_arg(
        &[super::support::pos(class)],
        &owner,
        "weakref.ReferenceType",
    )?;
    let this = new_reference(interp, &class, &obj, &callback)?;
    set_key(&this, key)?;
    Ok(this)
}

/// `KeyedRef.__init__(self, ob, callback, key)`: `super().__init__(ob, callback)`.
pub(super) fn keyed_init(args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&KEYED_INIT, args)?;
    Ok(Value::none())
}

/// A `KeyedRef` of `obj` with `callback` and `key`, as `WeakValueDictionary`
/// stores its values.
pub(super) fn make_keyed_ref(
    interp: &mut Interpreter,
    obj: &Value,
    callback: &Value,
    key: &Value,
) -> Result<Value> {
    let class = classes()?.keyed_ref.clone();
    let this = create(interp, &class, obj, callback, RefKind::Ref, 0)?;
    set_key(&this, key.clone())?;
    Ok(this)
}

fn set_key(this: &Value, key: Value) -> Result<()> {
    with_ref(this, |s| s.slots.borrow_mut().key = Some(key))
        .ok_or_else(|| type_error("KeyedRef.key: not a weak reference"))
}

fn missing_slot(this: &Value, name: &str) -> PyError {
    PyError::named(
        "AttributeError",
        format!("'{}' object has no attribute '{name}'", tp_name(this)),
    )
}

/// `KeyedRef.key` (slot read).
pub(super) fn keyed_key(this: &Value) -> Result<Value> {
    with_ref(this, |s| s.slots.borrow().key.clone())
        .flatten()
        .ok_or_else(|| missing_slot(this, "key"))
}

/// `KeyedRef.key = value` (slot write).
pub(super) fn set_keyed_key(this: &Value, value: Value) -> Result<()> {
    set_key(this, value)
}

/// Read one of the pure-Python subclasses' slots.
pub(super) fn slot_get(
    this: &Value,
    name: &str,
    read: impl FnOnce(&ExtraSlots) -> Option<Value>,
) -> Result<Value> {
    with_ref(this, |s| read(&s.slots.borrow()))
        .flatten()
        .ok_or_else(|| missing_slot(this, name))
}

/// Write one of the pure-Python subclasses' slots.
pub(super) fn slot_set(this: &Value, write: impl FnOnce(&mut ExtraSlots)) -> Result<()> {
    with_ref(this, |s| write(&mut s.slots.borrow_mut()))
        .ok_or_else(|| type_error("weakref: not a weak reference"))
}
