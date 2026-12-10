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
    matches!(
        insn,
        Insn::BinOp(..) | Insn::GetItem(..) | Insn::SetItem(..)
    )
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

/// Dispatch entry for [`UserDunderCacheEntry::NativeHit`] (#4075).
///
/// Mirrors `invoke_class_method`'s registry tail: when the registered native
/// comparison method publishes a positional vectorcall entry valid for 2 args,
/// dispatch directly via `&[Value; 2]`; otherwise call the expanded dispatch
/// entry with `&[ExpandedCallArg; 2]`.
#[derive(Clone, Copy)]
pub(crate) enum NativeComparisonDispatch {
    Fast(crate::builtin_registry::BuiltinFastDispatchFn),
    Expanded(crate::builtin_registry::BuiltinDispatchFn),
}

impl std::fmt::Debug for NativeComparisonDispatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fast(func) => f.debug_tuple("Fast").field(&(*func as usize)).finish(),
            Self::Expanded(func) => f.debug_tuple("Expanded").field(&(*func as usize)).finish(),
        }
    }
}

/// Boxed payload for [`UserDunderCacheEntry::NativeHit`] (#4075).
#[derive(Clone, Debug)]
pub(crate) struct NativeComparisonHit {
    /// Weak allocation identity of the left operand's class at fill time.
    /// Holding a `Weak` keeps the `Rc` allocation reserved so no newly created
    /// class can reuse the same address while this entry lives (ABA safety).
    pub(crate) class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    /// `PyClass::mutation_version` at fill time.
    pub(crate) class_version: u64,
    /// `pyrust_core::class_epoch()` at fill time.
    pub(crate) epoch: u64,
    /// Accepted right-operand shape (`Instance` or `NonInstance`).
    pub(crate) operand: UserDunderOperand,
    /// Direct registry dispatch entry for the forward comparison dunder.
    pub(crate) dispatch: NativeComparisonDispatch,
}

/// Boxed payload for [`UserDunderCacheEntry::DefaultDictGetItem`] and
/// [`UserDunderCacheEntry::DefaultDictSetItem`] (#3633).
#[derive(Clone, Debug)]
pub(crate) struct DefaultDictSubscriptHit {
    /// Weak allocation identity of the receiver's class at fill time
    /// (`collections.defaultdict` or an unoverridden subclass).
    pub(crate) class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    /// `PyClass::mutation_version` at fill time.
    pub(crate) class_version: u64,
    /// `pyrust_core::class_epoch()` at fill time.
    pub(crate) epoch: u64,
}

/// Per-site state of [`crate::bytecode::FnCode::user_dunder_cache`].
#[derive(Clone, Debug)]
pub(crate) enum UserDunderCacheEntry {
    /// Not yet observed (or invalidated for a refill).
    Empty,
    /// Monomorphic cached forward dunder.
    Hit(Box<UserDunderHit>),
    /// Monomorphic cached native comparison dunder (`==`, `!=`, `<`, `<=`,
    /// `>`, `>=`) resolved to a registered native `MethodDescriptor` (#4075).
    NativeHit(Box<NativeComparisonHit>),
    /// Monomorphic cached `collections.defaultdict` subscript read (`GetItem`)
    /// whose `__getitem__`, `__missing__`, and `__setitem__` all resolve to
    /// the canonical native `defaultdict` implementations (#3633).
    DefaultDictGetItem(Box<DefaultDictSubscriptHit>),
    /// Monomorphic cached `collections.defaultdict` subscript write (`SetItem`)
    /// whose `__setitem__` resolves to the canonical native implementation
    /// (#3633).
    DefaultDictSetItem(Box<DefaultDictSubscriptHit>),
    /// The site saw an uncacheable resolution or several operand shapes; it
    /// permanently takes the generic path.
    Megamorphic,
}

#[cfg(test)]
mod tests {
    use super::UserDunderCacheEntry;

    #[test]
    fn user_dunder_cache_entry_stays_compact() {
        assert_eq!(
            std::mem::size_of::<UserDunderCacheEntry>(),
            2 * std::mem::size_of::<usize>(),
            "UserDunderCacheEntry must stay boxed and compact (tag + single pointer)"
        );
    }
}
