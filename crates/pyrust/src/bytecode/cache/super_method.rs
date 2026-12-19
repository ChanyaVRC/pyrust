//! Per-site inline cache for the fused zero-argument `super().name(...)` call
//! (#3424).
//!
//! `Insn::LoadSuperMethod` resolves `name` along the MRO of `type(self)`,
//! starting after the method's defining class (`__class__`). That answer is a
//! pure function of three things: the receiver's class, the defining class,
//! and the contents of every class on that MRO. An entry therefore records the
//! two class identities plus the same `(mutation_version, class epoch)` stamp
//! the `GetAttr` / `CallMethod` caches use, and maps them to the resolved
//! method — the MRO position is implied, so a hit performs no MRO walk at all.
//!
//! A site is polymorphic in the receiver class by nature: a method that calls
//! `super().name()` runs for instances of every subclass, each with its own
//! MRO. A site keeps a few entries before giving up on caching.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use pyrust_core::{
    EnvRef, Environment, PyClass, UserFunction, UserFunctionKind, ValueKind, WeakValueCache,
};

use crate::value::Value;

/// Distinct `(receiver class, defining class)` pairs one site remembers.
pub(crate) const SUPER_METHOD_CACHE_WAYS: usize = 8;

/// Cached zero-argument `super()` defining-class (`__class__`) lookup for one
/// lexical `Environment` (#3925).
///
/// Both the environment and the resolved class are held weakly so the code
/// object never keeps a class or its lexical scope alive and cannot suffer an
/// allocator ABA collision when a factory-built class is dropped. Matching
/// `(env ptr, namespace_id, structure_version)` plus `class.strong_count() > 0`
/// proves the cached class is still alive and bound in the same unmodified
/// environment, letting the hit path skip `lookup_name_in_env(&interp.env, "__class__")`.
#[derive(Clone, Debug)]
struct SuperClassMemo {
    env: Weak<RefCell<Environment>>,
    namespace_id: u64,
    structure_version: u64,
    class: Weak<RefCell<PyClass>>,
}

impl SuperClassMemo {
    #[inline]
    fn new(
        env: &EnvRef,
        namespace_id: u64,
        structure_version: u64,
        class: &Rc<RefCell<PyClass>>,
    ) -> Self {
        Self {
            env: Rc::downgrade(env),
            namespace_id,
            structure_version,
            class: Rc::downgrade(class),
        }
    }

    #[inline]
    fn matches(
        &self,
        env: &EnvRef,
        namespace_id: u64,
        structure_version: u64,
    ) -> Option<*const RefCell<PyClass>> {
        if std::ptr::eq(self.env.as_ptr(), Rc::as_ptr(env))
            && self.namespace_id == namespace_id
            && self.structure_version == structure_version
            && self.class.strong_count() > 0
        {
            Some(self.class.as_ptr())
        } else {
            None
        }
    }
}

/// One resolved `(receiver class, defining class)` pair.
///
/// Both classes are held weakly: the code object must not keep a class alive,
/// and a retained weak allocation cannot be reused by a different class (the
/// ABA hazard a raw pointer would have).
#[derive(Clone, Debug)]
pub(crate) struct SuperMethodCacheEntry {
    /// `type(self)` observed when the entry was filled.
    self_class: Weak<RefCell<PyClass>>,
    /// The `__class__` cell observed when the entry was filled.
    start_class: Weak<RefCell<PyClass>>,
    /// `PyClass::mutation_version` of `self_class` at fill time.
    class_version: u64,
    /// `pyrust_core::class_epoch()` at fill time (catches edits anywhere on
    /// the MRO, including a re-parented `__bases__`).
    epoch: u64,
    /// The plain Python function the lookup resolved to, or `None` when it
    /// resolved to anything else (a descriptor, a builtin, a missing name), in
    /// which case the site takes the generic path without repeating the walk.
    ///
    /// Weak for the same reason as the method caches: the function can own
    /// the very code object that holds this cache.
    target: Option<WeakValueCache>,
    /// Direct weak reference to the target `UserFunction` for zero-`Value`
    /// trampoline entry on fused `CallSuperMethod` hits (#4246).
    ///
    /// Populated only for plain regular `UserFunction`s with `self_bind.is_none()`
    /// (matching `ClassObjAttrCacheEntry::tramp_func`), eliminating the
    /// `WeakValueCache -> Value -> Rc<UserFunction>` round-trip and extra
    /// `OpaqueSlot` clone/drop pair on every hot `super().m(...)` call.
    tramp_func: Option<Weak<UserFunction>>,
}

impl SuperMethodCacheEntry {
    #[inline]
    fn is_for_ptrs(
        &self,
        self_class_ptr: *const RefCell<PyClass>,
        start_class_ptr: *const RefCell<PyClass>,
    ) -> bool {
        std::ptr::eq(self.self_class.as_ptr(), self_class_ptr)
            && std::ptr::eq(self.start_class.as_ptr(), start_class_ptr)
    }

    #[inline]
    fn is_for(
        &self,
        self_class: &Rc<RefCell<PyClass>>,
        start_class: &Rc<RefCell<PyClass>>,
    ) -> bool {
        self.is_for_ptrs(Rc::as_ptr(self_class), Rc::as_ptr(start_class))
    }

    #[inline]
    fn probe_matched(&self, class_version: u64) -> SuperMethodProbe {
        if !pyrust_core::class_cache_stamp_matches(class_version, self.class_version, self.epoch) {
            return SuperMethodProbe::Miss;
        }
        match &self.target {
            // A dead function means the class attribute was replaced by a
            // path that bypassed the stamp; resolve again.
            Some(target) => target
                .upgrade()
                .map_or(SuperMethodProbe::Miss, SuperMethodProbe::Method),
            None => SuperMethodProbe::NotPlainMethod,
        }
    }

    #[inline]
    fn probe_tramp_matched(&self, class_version: u64) -> Option<Rc<UserFunction>> {
        if !pyrust_core::class_cache_stamp_matches(class_version, self.class_version, self.epoch) {
            return None;
        }
        self.tramp_func.as_ref()?.upgrade()
    }
}

/// Boxed payload for an active `LoadSuperMethod` cache site.
///
/// Keeping the canonical `super` class identity and the `__class__` memo
/// alongside the first `(receiver, defining)` entry in one allocation avoids a
/// second pointer chase and a thread-local singleton lookup on monomorphic
/// sites, while keeping [`SuperMethodSite`] compact (16 bytes).
#[derive(Clone, Debug)]
pub(crate) struct SuperMethodSiteData {
    super_class: Weak<RefCell<PyClass>>,
    class_memo: Option<SuperClassMemo>,
    first: SuperMethodCacheEntry,
    extra: Vec<SuperMethodCacheEntry>,
}

impl SuperMethodSiteData {
    #[inline]
    fn probe_ptrs(
        &self,
        self_class_ptr: *const RefCell<PyClass>,
        start_class_ptr: *const RefCell<PyClass>,
        class_version: u64,
    ) -> SuperMethodProbe {
        if self.first.is_for_ptrs(self_class_ptr, start_class_ptr) {
            return self.first.probe_matched(class_version);
        }
        for entry in &self.extra {
            if entry.is_for_ptrs(self_class_ptr, start_class_ptr) {
                return entry.probe_matched(class_version);
            }
        }
        SuperMethodProbe::Miss
    }

    #[inline]
    fn probe_tramp_ptrs(
        &self,
        self_class_ptr: *const RefCell<PyClass>,
        start_class_ptr: *const RefCell<PyClass>,
        class_version: u64,
    ) -> Option<Rc<UserFunction>> {
        if self.first.is_for_ptrs(self_class_ptr, start_class_ptr) {
            return self.first.probe_tramp_matched(class_version);
        }
        for entry in &self.extra {
            if entry.is_for_ptrs(self_class_ptr, start_class_ptr) {
                return entry.probe_tramp_matched(class_version);
            }
        }
        None
    }
}

/// Outcome of probing a site for one `(receiver class, defining class)` pair.
pub(crate) enum SuperMethodProbe {
    /// The pair resolves to this plain Python function.
    Method(Value),
    /// The pair is known not to resolve to a plain Python function.
    NotPlainMethod,
    /// Nothing usable is cached for the pair; resolve it and call
    /// [`SuperMethodSite::record`].
    Miss,
}

/// Per-`LoadSuperMethod`-site cache state.
#[derive(Clone, Debug, Default)]
pub(crate) enum SuperMethodSite {
    /// Nothing observed yet.
    #[default]
    Empty,
    /// Up to [`SUPER_METHOD_CACHE_WAYS`] resolved pairs plus a per-site
    /// `__class__` memo in a single boxed payload.
    Entries(Box<SuperMethodSiteData>),
    /// More pairs than the site can hold: resolve on every execution.
    Megamorphic,
    /// The first resolution was not a plain method (`super().__init__()` into
    /// a builtin base, a property, ...): the site always takes the generic
    /// path and never pays for a resolution attempt again.
    Generic,
}

impl SuperMethodSite {
    /// Whether the site wants a resolution attempt at all.
    #[inline]
    pub(crate) fn is_generic(&self) -> bool {
        matches!(self, Self::Generic)
    }

    /// `(plain-method pairs, other pairs)` currently cached, for tests.
    #[cfg(test)]
    pub(crate) fn cached_pairs(&self) -> Option<(usize, usize)> {
        let Self::Entries(data) = self else {
            return None;
        };
        let total = 1 + data.extra.len();
        let methods = usize::from(data.first.target.is_some())
            + data
                .extra
                .iter()
                .filter(|entry| entry.target.is_some())
                .count();
        Some((methods, total - methods))
    }

    /// Whether the site currently holds a live `__class__` memo, for tests.
    #[cfg(test)]
    pub(crate) fn has_live_class_memo(&self) -> bool {
        let Self::Entries(data) = self else {
            return false;
        };
        data.class_memo
            .as_ref()
            .is_some_and(|memo| memo.env.strong_count() > 0 && memo.class.strong_count() > 0)
    }

    /// Number of entries with a live `tramp_func` weak target, for tests (#4246).
    #[cfg(test)]
    pub(crate) fn live_tramp_func_count(&self) -> usize {
        let Self::Entries(data) = self else {
            return 0;
        };
        let is_live = |entry: &SuperMethodCacheEntry| {
            entry.tramp_func.as_ref().and_then(Weak::upgrade).is_some()
        };
        usize::from(is_live(&data.first)) + data.extra.iter().filter(|e| is_live(e)).count()
    }

    /// Single-probe fast path for fused `CallSuperMethod` (#4246): verifies
    /// `callee_class_ptr` (from zero-clone `GlobalCacheEntry::lookup_py_class_ptr`),
    /// validates the cached `__class__` memo, checks the `(self_class_ptr,
    /// class_version, epoch)` stamp, and directly upgrades `tramp_func` without
    /// touching `WeakValueCache` or cloning an `OpaqueSlot`.
    #[inline]
    pub(crate) fn probe_with_cached_class_tramp(
        &self,
        callee_class_ptr: usize,
        env: &EnvRef,
        namespace_id: u64,
        structure_version: u64,
        self_class_ptr: *const RefCell<PyClass>,
        class_version: u64,
    ) -> Option<Rc<UserFunction>> {
        let Self::Entries(data) = self else {
            return None;
        };
        if data.super_class.as_ptr() as usize != callee_class_ptr {
            return None;
        }
        let start_class_ptr =
            data.class_memo
                .as_ref()?
                .matches(env, namespace_id, structure_version)?;
        data.probe_tramp_ptrs(self_class_ptr, start_class_ptr, class_version)
    }

    /// Combined fast-path probe: verifies `callee_class` is the thread's
    /// canonical `super` singleton without a TLS lookup, validates the cached
    /// `__class__` memo for `(env, namespace_id, structure_version)`, and
    /// probes `(self_class_ptr, start_class_ptr, class_version)` in one match.
    ///
    /// Returns `None` when `callee_class` or the `__class__` memo misses
    /// (caller falls back to the cold miss path), or `Some(probe)` on a memo
    /// hit.
    #[inline]
    pub(crate) fn probe_with_cached_class(
        &self,
        callee_class: &Rc<RefCell<PyClass>>,
        env: &EnvRef,
        namespace_id: u64,
        structure_version: u64,
        self_class_ptr: *const RefCell<PyClass>,
        class_version: u64,
    ) -> Option<SuperMethodProbe> {
        let Self::Entries(data) = self else {
            return None;
        };
        if !std::ptr::eq(data.super_class.as_ptr(), Rc::as_ptr(callee_class)) {
            return None;
        }
        let start_class_ptr =
            data.class_memo
                .as_ref()?
                .matches(env, namespace_id, structure_version)?;
        Some(data.probe_ptrs(self_class_ptr, start_class_ptr, class_version))
    }

    /// Look up `(self_class, start_class)`; `class_version` is the current
    /// `mutation_version` of `self_class`.
    #[inline]
    pub(crate) fn probe(
        &self,
        self_class: &Rc<RefCell<PyClass>>,
        start_class: &Rc<RefCell<PyClass>>,
        class_version: u64,
    ) -> SuperMethodProbe {
        let Self::Entries(data) = self else {
            return SuperMethodProbe::Miss;
        };
        data.probe_ptrs(
            Rc::as_ptr(self_class),
            Rc::as_ptr(start_class),
            class_version,
        )
    }

    /// Refresh the per-site `__class__` memo after an `entries` hit whose
    /// memo missed (e.g., switching back to another factory-created class
    /// sharing this `FnCode`, or after a namespace version bump).
    pub(crate) fn record_class_memo(
        &mut self,
        env: &EnvRef,
        namespace_id: u64,
        structure_version: u64,
        start_class: &Rc<RefCell<PyClass>>,
    ) {
        if let Self::Entries(data) = self {
            data.class_memo = Some(SuperClassMemo::new(
                env,
                namespace_id,
                structure_version,
                start_class,
            ));
        }
    }

    /// Record a fresh resolution for `(self_class, start_class)`: `target` is
    /// the plain Python function it found, or `None` for any other outcome.
    /// `class_memo_env` supplies `(env, namespace_id, structure_version)` when
    /// `start_class` is cacheable for this lexical environment.
    pub(crate) fn record(
        &mut self,
        super_class: &Rc<RefCell<PyClass>>,
        self_class: &Rc<RefCell<PyClass>>,
        start_class: &Rc<RefCell<PyClass>>,
        class_version: u64,
        target: Option<&Value>,
        class_memo_env: Option<(&EnvRef, u64, u64)>,
    ) {
        if matches!(self, Self::Megamorphic | Self::Generic) {
            return;
        }
        let Some((class_version, epoch)) = pyrust_core::class_cache_stamp(class_version) else {
            return;
        };
        let tramp_func = match target {
            Some(value) => match value.kind() {
                ValueKind::UserFunction(function)
                    if matches!(function.kind, UserFunctionKind::Regular)
                        && function.self_bind.is_none() =>
                {
                    Some(Rc::downgrade(function))
                }
                _ => None,
            },
            None => None,
        };
        let target = match target {
            Some(value) => match WeakValueCache::new(value) {
                Some(weak) => Some(weak),
                // Not representable without owning the function: leave the
                // pair uncached so it is simply resolved each time.
                None => return,
            },
            None => None,
        };
        let class_memo = class_memo_env.map(|(env, namespace_id, structure_version)| {
            SuperClassMemo::new(env, namespace_id, structure_version, start_class)
        });
        let entry = SuperMethodCacheEntry {
            self_class: Rc::downgrade(self_class),
            start_class: Rc::downgrade(start_class),
            class_version,
            epoch,
            target,
            tramp_func,
        };
        match self {
            Self::Empty => {
                *self = if entry.target.is_some() {
                    Self::Entries(Box::new(SuperMethodSiteData {
                        super_class: Rc::downgrade(super_class),
                        class_memo,
                        first: entry,
                        extra: Vec::new(),
                    }))
                } else {
                    Self::Generic
                };
            }
            Self::Entries(data) => {
                if let Some(memo) = class_memo {
                    data.class_memo = Some(memo);
                } else if data
                    .class_memo
                    .as_ref()
                    .is_some_and(|memo| memo.class.strong_count() == 0)
                {
                    data.class_memo = None;
                }
                if data.first.is_for(self_class, start_class) {
                    data.first = entry;
                    return;
                }
                if let Some(stale) = data
                    .extra
                    .iter_mut()
                    .find(|cached| cached.is_for(self_class, start_class))
                {
                    *stale = entry;
                    return;
                }
                if 1 + data.extra.len() >= SUPER_METHOD_CACHE_WAYS {
                    // Classes built in a loop leave dead pairs behind.
                    data.extra.retain(|cached| {
                        cached.self_class.strong_count() > 0
                            && cached.start_class.strong_count() > 0
                    });
                    if data.first.self_class.strong_count() == 0
                        || data.first.start_class.strong_count() == 0
                    {
                        data.first = entry;
                        return;
                    }
                }
                if 1 + data.extra.len() < SUPER_METHOD_CACHE_WAYS {
                    data.extra.push(entry);
                } else {
                    *self = Self::Megamorphic;
                }
            }
            Self::Megamorphic | Self::Generic => {}
        }
    }
}
