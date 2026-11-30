//! Class-stamped inline cache for user-class operator dunders (#3572).
//!
//! `a + b`, `a == b`, `a < b` and `o[i]` on instances of plain Python classes
//! otherwise repeat the full special-method MRO lookup and a native call
//! frame on every execution.  A [`UserDunderCacheEntry`] records, per
//! `BinOp` / `GetItem` site, the `Regular` Python function the left operand's
//! class resolved the forward dunder (`__add__`, `__eq__`, `__getitem__`, …)
//! to, so a warm hit dispatches it straight through the call trampoline.
//!
//! A hit is guarded exactly like [`super::AttrCacheEntry::ClassAttr`]: the
//! left operand's weak class identity, `PyClass::mutation_version`, and the
//! global class epoch (which catches ancestor edits and every class-attribute
//! write, including a reflected dunder added to the right operand's class).
//! The right operand is part of the key too, because CPython's
//! subclass-reflected-first rule depends on it; see [`UserDunderOperand`].

use crate::bytecode::Insn;

/// Returns `true` if `insn` can populate
/// [`crate::bytecode::FnCode::user_dunder_cache`].
#[inline]
pub(crate) fn is_user_dunder_cache_site(insn: &Insn) -> bool {
    matches!(insn, Insn::BinOp(..) | Insn::GetItem(..))
}

/// What the right operand (or subscript) of a cached site must look like for
/// the cached forward dunder to be the first — and, unless it returns
/// `NotImplemented`, the only — method the slow path would call.
#[derive(Clone, Debug)]
pub(crate) enum UserDunderOperand {
    /// `GetItem`: any bound value except a built-in object (a `slice`
    /// object is rerouted through the slicing path before `__getitem__`).
    Subscript,
    /// `BinOp`: a bound value that is neither a Python-class instance nor a
    /// built-in object (`int`, `float`, `str`, containers, classes, …).
    /// Such a right operand can never claim reflected-subclass priority, and
    /// it is never a `mappingproxy` that `==` / `|` would unwrap first.
    NonInstance,
    /// `BinOp`: an instance of exactly this class, which was either the left
    /// operand's own class or not a subclass of it at fill time, so the left
    /// operand's forward dunder runs first.  Weak for the same ABA reason as
    /// the left class identity.
    Instance(std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>),
}

/// Boxed payload for [`UserDunderCacheEntry::Hit`].
#[derive(Clone, Debug)]
pub(crate) struct UserDunderHit {
    /// Weak allocation identity of the left operand's class at fill time.
    pub(crate) class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    /// `PyClass::mutation_version` at fill time.
    pub(crate) class_version: u64,
    /// `pyrust_core::class_epoch()` at fill time.
    pub(crate) epoch: u64,
    /// Accepted right-operand shape.
    pub(crate) operand: UserDunderOperand,
    /// The forward dunder: a trampoline-eligible `Regular` Python function.
    /// Weak because the function may reference the very `FnCode` that owns
    /// this cache; the class keeps it alive while the stamp holds.
    pub(crate) function: std::rc::Weak<pyrust_core::UserFunction>,
}

/// Per-site state of [`crate::bytecode::FnCode::user_dunder_cache`].
#[derive(Clone, Debug)]
pub(crate) enum UserDunderCacheEntry {
    /// Not yet observed (or invalidated for a refill).
    Empty,
    /// Monomorphic cached forward dunder.
    Hit(Box<UserDunderHit>),
    /// The site saw an uncacheable resolution or several operand shapes; it
    /// permanently takes the generic path.
    Megamorphic,
}
