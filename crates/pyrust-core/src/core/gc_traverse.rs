//! Conservative-by-default garbage-collector edge traversal protocol (U14a).
//!
//! Every heap object reports the exact strong references it owns through
//! [`GcVisitor`]: one visit per owned strong count. Built-in and native types
//! whose edges are not yet enumerated default to [`GcTraverse::Opaque`], which
//! downstream collectors treat as externally reachable (fail-safe).

use std::any::Any;
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

use crate::environment::{CellSlot, EnvRef, Environment};
use crate::object_model::{
    BuiltinState, BuiltinTypeOps, FrozenSetKey, GeneratorCell, ListInner, PyClass, PyDict,
    PyInstance, PyKey, PyModule, SetInner, TupleInner, UserFunction, Value,
};

/// Outcome of traversing one GC graph node.
///
/// [`GcTraverse::Opaque`] means at least one owned edge could not be reported
/// (for example, an unmigrated built-in type, a currently borrowed `RefCell`,
/// or an immortal slot) and directs the collector to treat the node as
/// externally reachable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GcTraverse {
    Complete,
    Opaque,
}

impl GcTraverse {
    /// Combine two traversal outcomes: complete only when both are complete.
    #[inline]
    pub const fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Complete, Self::Complete) => Self::Complete,
            _ => Self::Opaque,
        }
    }
}

/// Discriminator of a heap node in PyRust's two-level reference-counting graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GcNodeKind {
    Slot,
    List,
    Tuple,
    Dict,
    Set,
    Instance,
    Class,
    Function,
    Generator,
    Cell,
    Env,
    ValueBox,
    OnceValueBox,
    FrozenSetKey,
    Builtin,
    Module,
}

/// Stable address-plus-kind identity for one node in a GC traversal pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GcNodeKey {
    pub kind: GcNodeKind,
    pub addr: usize,
}

/// Non-owning typed pointer to a live heap node in the GC object graph.
///
/// The raw pointer matches `Rc::as_ptr` for `Rc`-backed payloads and the
/// `OpaqueSlot` slab address for [`GcNodeRef::Slot`]. Callers must keep the
/// referenced allocation alive while inspecting its refcount or edges.
#[derive(Clone, Copy)]
pub enum GcNodeRef {
    Slot(*const ()),
    List(*const ListInner),
    Tuple(*const TupleInner),
    Dict(*const RefCell<PyDict>),
    Set(*const SetInner),
    Instance(*const RefCell<PyInstance>),
    Class(*const RefCell<PyClass>),
    Function(*const UserFunction),
    Generator(*const GeneratorCell),
    Cell(*const RefCell<Option<Value>>),
    Env(*const RefCell<Environment>),
    ValueBox(*const RefCell<Value>),
    OnceValueBox(*const OnceCell<Value>),
    FrozenSetKey(*const FrozenSetKey),
    Builtin {
        ops: &'static dyn BuiltinTypeOps,
        state: *const RefCell<Box<dyn Any>>,
    },
    Module(*const RefCell<PyModule>),
}

impl GcNodeRef {
    #[inline]
    pub fn kind(self) -> GcNodeKind {
        match self {
            Self::Slot(_) => GcNodeKind::Slot,
            Self::List(_) => GcNodeKind::List,
            Self::Tuple(_) => GcNodeKind::Tuple,
            Self::Dict(_) => GcNodeKind::Dict,
            Self::Set(_) => GcNodeKind::Set,
            Self::Instance(_) => GcNodeKind::Instance,
            Self::Class(_) => GcNodeKind::Class,
            Self::Function(_) => GcNodeKind::Function,
            Self::Generator(_) => GcNodeKind::Generator,
            Self::Cell(_) => GcNodeKind::Cell,
            Self::Env(_) => GcNodeKind::Env,
            Self::ValueBox(_) => GcNodeKind::ValueBox,
            Self::OnceValueBox(_) => GcNodeKind::OnceValueBox,
            Self::FrozenSetKey(_) => GcNodeKind::FrozenSetKey,
            Self::Builtin { .. } => GcNodeKind::Builtin,
            Self::Module(_) => GcNodeKind::Module,
        }
    }

    #[inline]
    pub fn addr(self) -> usize {
        match self {
            Self::Slot(p) => p as usize,
            Self::List(p) => p as usize,
            Self::Tuple(p) => p as usize,
            Self::Dict(p) => p as usize,
            Self::Set(p) => p as usize,
            Self::Instance(p) => p as usize,
            Self::Class(p) => p as usize,
            Self::Function(p) => p as usize,
            Self::Generator(p) => p as usize,
            Self::Cell(p) => p as usize,
            Self::Env(p) => p as usize,
            Self::ValueBox(p) => p as usize,
            Self::OnceValueBox(p) => p as usize,
            Self::FrozenSetKey(p) => p as usize,
            Self::Builtin { state, .. } => state as usize,
            Self::Module(p) => p as usize,
        }
    }

    #[inline]
    pub fn key(self) -> GcNodeKey {
        GcNodeKey {
            kind: self.kind(),
            addr: self.addr(),
        }
    }
}

/// Sink receiving exact outgoing strong edges during a GC traversal.
pub trait GcEdgeSink {
    /// Whether traversal should also visit edges retained inside internal
    /// caches (such as dict/set Python-hash shadow tables and class
    /// construction caches).
    ///
    /// Exact refcount/collector traversals keep the default `true`; Python
    /// introspection (`gc.get_referents`) overrides this to `false` so
    /// duplicate internal cache entries are not exposed to user code.
    fn include_internal_caches(&self) -> bool {
        true
    }

    fn visit_value(&mut self, value: &Value);

    /// Visit a dict/set/frozenset key. The default recurses only into
    /// container-bearing key variants (`Object`, `Tuple`, `FrozenSet`) for
    /// exact GC edge counting.
    fn visit_key(&mut self, key: &PyKey) {
        match key {
            PyKey::Object { value, .. } => self.visit_value(value),
            PyKey::Tuple(items) => {
                for item in items.iter() {
                    self.visit_key(item);
                }
            }
            PyKey::FrozenSet(rc) => self.visit_frozenset_key(rc),
            PyKey::Int(_)
            | PyKey::BigInt(_)
            | PyKey::Float(_)
            | PyKey::Str(_)
            | PyKey::Bool(_)
            | PyKey::None
            | PyKey::Ellipsis
            | PyKey::NotImplemented
            | PyKey::Bytes(_)
            | PyKey::Complex(_, _) => {}
        }
    }

    fn visit_dict(&mut self, rc: &Rc<RefCell<PyDict>>);
    fn visit_set(&mut self, rc: &Rc<SetInner>);
    fn visit_instance(&mut self, rc: &Rc<RefCell<PyInstance>>);
    fn visit_class(&mut self, rc: &Rc<RefCell<PyClass>>);
    fn visit_function(&mut self, rc: &Rc<UserFunction>);
    fn visit_generator(&mut self, rc: &Rc<GeneratorCell>);
    fn visit_module(&mut self, rc: &Rc<RefCell<PyModule>>);
    fn visit_env(&mut self, rc: &EnvRef);
    fn visit_cell(&mut self, cell: &CellSlot);
    fn visit_value_box(&mut self, rc: &Rc<RefCell<Value>>);
    fn visit_once_value_box(&mut self, rc: &Rc<OnceCell<Value>>);
    fn visit_frozenset_key(&mut self, rc: &Rc<FrozenSetKey>);
    fn visit_builtin_state(&mut self, ops: &'static dyn BuiltinTypeOps, rc: &BuiltinState);
}

/// Edge visitor handed to traversal implementations.
///
/// Each call MUST correspond to exactly one strong reference count owned by
/// the object being traversed.
pub struct GcVisitor<'a> {
    sink: &'a mut dyn GcEdgeSink,
}

impl<'a> GcVisitor<'a> {
    #[inline]
    pub fn new(sink: &'a mut dyn GcEdgeSink) -> Self {
        Self { sink }
    }

    #[inline]
    pub fn include_internal_caches(&self) -> bool {
        self.sink.include_internal_caches()
    }

    #[inline]
    pub fn value(&mut self, v: &Value) {
        self.sink.visit_value(v);
    }

    #[inline]
    pub fn values<'v>(&mut self, vs: impl IntoIterator<Item = &'v Value>) {
        for v in vs {
            self.sink.visit_value(v);
        }
    }

    #[inline]
    pub fn key(&mut self, k: &PyKey) {
        self.sink.visit_key(k);
    }

    #[inline]
    pub fn dict(&mut self, rc: &Rc<RefCell<PyDict>>) {
        self.sink.visit_dict(rc);
    }

    #[inline]
    pub fn set(&mut self, rc: &Rc<SetInner>) {
        self.sink.visit_set(rc);
    }

    #[inline]
    pub fn instance(&mut self, rc: &Rc<RefCell<PyInstance>>) {
        self.sink.visit_instance(rc);
    }

    #[inline]
    pub fn class(&mut self, rc: &Rc<RefCell<PyClass>>) {
        self.sink.visit_class(rc);
    }

    #[inline]
    pub fn function(&mut self, rc: &Rc<UserFunction>) {
        self.sink.visit_function(rc);
    }

    #[inline]
    pub fn generator(&mut self, rc: &Rc<GeneratorCell>) {
        self.sink.visit_generator(rc);
    }

    #[inline]
    pub fn module(&mut self, rc: &Rc<RefCell<PyModule>>) {
        self.sink.visit_module(rc);
    }

    #[inline]
    pub fn env(&mut self, rc: &EnvRef) {
        self.sink.visit_env(rc);
    }

    #[inline]
    pub fn cell(&mut self, c: &CellSlot) {
        self.sink.visit_cell(c);
    }

    #[inline]
    pub fn value_box(&mut self, rc: &Rc<RefCell<Value>>) {
        self.sink.visit_value_box(rc);
    }

    #[inline]
    pub fn once_value_box(&mut self, rc: &Rc<OnceCell<Value>>) {
        self.sink.visit_once_value_box(rc);
    }

    #[inline]
    pub fn frozenset_key(&mut self, rc: &Rc<FrozenSetKey>) {
        self.sink.visit_frozenset_key(rc);
    }

    #[inline]
    pub fn builtin_state(&mut self, ops: &'static dyn BuiltinTypeOps, rc: &BuiltinState) {
        self.sink.visit_builtin_state(ops, rc);
    }
}

/// `(traverse, clear, claim_finalization)` hooks installed by `pyrust` for
/// type-erased [`GeneratorCell`] payloads (`GeneratorFrame`, `AsyncGenASend`, …).
///
/// `clear` receives the `RefCell<Box<dyn Any>>` directly so it can extract
/// owned `Value`s under `try_borrow_mut()` and drop them after releasing the
/// borrow. `claim_finalization` is PEP 442's "check and set `FINALIZED`"
/// step for cyclic garbage (U14d): when the suspended frame would run code if
/// closed, it marks the frame finalized and returns `true`, so the collector
/// hands it to the interpreter's finalizer exactly once.
pub type GeneratorGcHooks = (
    fn(&dyn Any, &mut GcVisitor<'_>) -> GcTraverse,
    fn(&RefCell<Box<dyn Any>>),
    fn(&RefCell<Box<dyn Any>>) -> bool,
);

static GENERATOR_GC_HOOKS: OnceLock<GeneratorGcHooks> = OnceLock::new();

/// Install the runtime's generator-state GC traversal and clear hooks.
/// Safe to call multiple times — only the first call wins.
pub fn install_generator_gc_hooks(hooks: GeneratorGcHooks) {
    let _ = GENERATOR_GC_HOOKS.set(hooks);
}

#[inline]
pub(crate) fn generator_gc_hooks() -> Option<GeneratorGcHooks> {
    GENERATOR_GC_HOOKS.get().copied()
}
