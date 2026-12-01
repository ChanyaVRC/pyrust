//! Keyword-call binding and expanded-call shape cache protocol.

use smallvec::SmallVec;

/// Per-call-site inline cache for `Insn::CallKw` (issue #2382).
///
/// A keyword call `f(a=1, b=2, c=3)` binds each keyword argument to a parameter
/// by name.  The slow path linearly scans `function.params` for every keyword
/// on every call — O(nkw × nparams) string comparisons.  This cache records,
/// once per call site, the parameter index each keyword name maps to, so the
/// binder can write each keyword value straight into its slot with no string
/// comparison and no defaults/missing scan when the cached shape matches.
///
/// Identity guard: `param_binds_ptr` is a weak reference to
/// `function.param_binds`. `param_binds` is shared (via `Rc`) across every
/// closure produced by the same `def`, and is immutable, so its allocation is a stable identity for
/// "this exact function prototype".  Two closures from one `def` share the
/// pointer → hit (correct: same params); a different function → different
/// pointer → miss.  No version/epoch is needed because `param_binds` never
/// mutates after construction.
///
/// `slots[i]` is the parameter index that the `i`-th keyword name (in the call
/// site's `kwnames` tuple order) binds to.  Filled only when the cached call is
/// *simple*: every keyword maps to a distinct, non-positional-only,
/// non-keyword-collecting parameter, the positionals exactly fill the leading
/// params, and no parameter is bound twice.  Any deviation (unexpected keyword,
/// duplicate, positional-only-as-keyword, missing required, **kwargs param,
/// arity mismatch) marks the site `Fallback` so it permanently takes the
/// general binder, which owns the CPython-parity diagnostics.
///
/// The cache retains a weak allocation identity for `param_binds`.  A call-site
/// `FnCode` may outlive a previously observed callee, so a bare pointer would
/// permit allocator-address reuse to apply the old slot plan to a different
/// signature.  `Weak` prevents that ABA collision without retaining the
/// function strongly.
/// Boxed payload for [`KwCallCacheEntry::Simple`] so the enum stays compact
/// (`<= 24` bytes instead of inlining `SmallVec<[u32; 4]>`).
///
/// The whole plan is read in place under the cache's short borrow on every hit
/// (#3591): nothing is cloned, and the values are bound straight from the
/// caller's registers into the callee's registers.
#[derive(Clone)]
pub struct KwCallSimpleCache {
    pub param_binds_ptr: std::rc::Weak<Vec<pyrust_core::ParamBind>>,
    /// Positional arguments filling params `0..npos`, a bound method's
    /// receiver included.
    pub npos: u8,
    /// Whether the callee prototype can run as a VM trampoline frame (#3591):
    /// a `Regular` function whose bytecode is non-generator, non-coroutine,
    /// handler-free and own-cell-free. Keyword-only parameters are allowed,
    /// because the plan binds every parameter by index.
    pub trampoline: bool,
    /// One param index per keyword name, in `kwnames` tuple order.
    pub slots: SmallVec<[u32; 4]>,
    /// The params this call shape leaves unbound, in ascending order, each
    /// filled from its default on every call (#3591).
    pub omitted: SmallVec<[u32; 4]>,
}

/// [`KwCallVariadicCache::slots`] marker: this keyword collects into the
/// callee's `**kwargs` dict instead of binding a named parameter (#3637).
pub const KW_SLOT_VARKW: u32 = u32::MAX;

/// Boxed payload for [`KwCallCacheEntry::Variadic`] (#3637): the keyword plan
/// of a call site whose callee has `*args` and/or `**kwargs`.
///
/// Built only for a trampoline-eligible callee and a call shape that binds
/// without any diagnostic: the positionals fill the `nfixed` leading
/// positional parameters, the surplus (if any) collects into `*args`; each
/// keyword names a distinct, unbound, non-positional-only parameter or (with
/// `**kwargs`) collects into the dict; and every parameter left unbound has a
/// default. Consumed only by the VM trampoline; the native keyword path treats
/// it like `Fallback` and runs the general binder.
#[derive(Clone)]
pub struct KwCallVariadicCache {
    pub param_binds_ptr: std::rc::Weak<Vec<pyrust_core::ParamBind>>,
    /// Positional arguments, a bound method's receiver included.
    pub npos: u8,
    /// Leading parameters that accept a positional argument.
    pub nfixed: u32,
    /// The `*args` parameter's index, when the callee has one.
    pub star: Option<u32>,
    /// The `**kwargs` parameter's index, when the callee has one.
    pub varkw: Option<u32>,
    /// One param index per keyword name, in `kwnames` tuple order, or
    /// [`KW_SLOT_VARKW`] for a keyword collected into `**kwargs`.
    pub slots: SmallVec<[u32; 4]>,
    /// The names of the [`KW_SLOT_VARKW`] keywords, in call order: the
    /// `**kwargs` dict's keys.
    pub varkw_names: SmallVec<[pyrust_core::Value; 2]>,
    /// The fixed and keyword-only params this call shape leaves unbound, in
    /// ascending order, each filled from its default on every call.
    pub omitted: SmallVec<[u32; 4]>,
}

/// Boxed payload for [`KwCallCacheEntry::ExSimple`] so the enum stays compact
/// (`<= 24` bytes instead of inlining `SmallVec<[Box<str>; 4]>` + `SmallVec<[u32; 4]>`).
#[derive(Clone)]
pub struct KwCallExSimpleCache {
    pub param_binds_ptr: std::rc::Weak<Vec<pyrust_core::ParamBind>>,
    pub npos: u8,
    /// The `**d` dict's `str` keys, in iteration order, for the shape guard.
    pub keyset: SmallVec<[Box<str>; 4]>,
    /// One param index per key in `keyset` order.
    pub slots: SmallVec<[u32; 4]>,
}

/// Boxed payload for [`KwCallCacheEntry::ExArgs`] so the enum stays compact
/// (`<= 24` bytes instead of inlining `SmallVec<[Box<str>; 4]>` + `SmallVec<[u32; 4]>`).
#[derive(Clone)]
pub struct KwCallExArgsCache {
    pub param_binds_ptr: std::rc::Weak<Vec<pyrust_core::ParamBind>>,
    pub total_pos: u32,
    /// The `**kw` dict's `str` keys, in iteration order (empty if no `**kw`).
    pub keyset: SmallVec<[Box<str>; 4]>,
    /// One param index per keyword in `keyset` order.
    pub slots: SmallVec<[u32; 4]>,
}

#[derive(Clone)]
pub enum KwCallCacheEntry {
    /// Monomorphic: one function prototype seen, and its binding is simple.
    /// `slots[i]` = param index for keyword `i`; `npos` positional args fill
    /// params `0..npos`.  Validated by `param_binds_ptr` identity.
    Simple(Box<KwCallSimpleCache>),
    /// Monomorphic keyword plan for a `*args` / `**kwargs` callee (#3637),
    /// consumed by the VM trampoline only.
    Variadic(Box<KwCallVariadicCache>),
    /// This site is not simple (or went polymorphic) — always use the general
    /// binder.  Set permanently; never re-filled.
    Fallback,
    /// `Insn::CallEx` (`f(**d)`) monomorphic shape cache (issue #2393).  The
    /// `**d` keys are dynamic, so in addition to the `param_binds_ptr` callee
    /// identity this records the exact `keyset` last observed for the splat dict
    /// (its `str` keys in iteration order).  On a hit — same callee prototype,
    /// same `npos`, and the dict's keys equal `keyset` in order — the keyword
    /// values bind straight into `slots` (the parameter index for each key, in
    /// `keyset` order), reusing the #2382 fast bind with no dict copy and no name
    /// scan.  Any key-set change re-resolves (re-fills) rather than pinning to
    /// `Fallback`, so a call site cycling over a small number of stable shapes
    /// still gets the fast bind on the shape it most recently saw.
    ExSimple(Box<KwCallExSimpleCache>),
    /// `Insn::CallExArgs` (`f(<pos…>, *args[, **kw])`) monomorphic shape cache.
    /// Both the `*args` length and the `**kw` keys are dynamic, so alongside the
    /// `param_binds_ptr` callee identity this records the exact `total_pos`
    /// (leading positionals + splat length) and `**kw` `keyset` last observed.  On
    /// a hit — same callee prototype, same `total_pos`, and the dict's keys equal
    /// `keyset` in order — the positional and keyword values bind straight into
    /// `slots`.  A `total_pos` or key-set change re-resolves (re-fills) rather than
    /// pinning `Fallback`, so a wrapper forwarding a varying number of positionals
    /// still fast-binds on the arity it most recently saw.  `keyset` is empty when
    /// the call has no `**kw`.
    ExArgs(Box<KwCallExArgsCache>),
    /// `Insn::CallExArgs` where the callee is a VARIADIC (`*args`/`**kwargs`)
    /// plain user function — the decorator-chain forward shape
    /// `wrapper(*a,**k) -> inner(*args, **kw)`.  Such callees can't fast-bind into
    /// fixed slots (the general `kwcall_resolve_simple` rejects them), but the
    /// splat handler can still skip the `ExpandedCallArg` buffer + the second
    /// per-arg clone by feeding the leading positionals + splat elements and the
    /// `**kw` entries STRAIGHT into `call_user_function_variadic_split`.  Only the
    /// `param_binds_ptr` callee identity is cached (the arg counts / keys are
    /// re-read each call); a polymorphic site whose callee prototype changes
    /// re-resolves.
    ///
    /// `pure_forward` records the once-detected callee shape: `true` iff the
    /// callee's params are exactly a single `*args` plus an optional `**kwargs`
    /// and NOTHING else (no fixed positional / keyword-only / positional-only
    /// params) — the pure `def inner(*A)` / `def inner(*A, **K)` forward target.
    /// On a hit the splat handler builds the callee's `*A` tuple and `**K` dict
    /// DIRECTLY and binds them into the two param registers, skipping the
    /// `positional_vals` / `keyword_vals` / `param_vals` intermediate vectors
    /// (#2852).  `false` keeps the generic `call_user_function_variadic_split`
    /// forward.
    ExArgsVariadic {
        param_binds_ptr: std::rc::Weak<Vec<pyrust_core::ParamBind>>,
        pure_forward: bool,
    },
}

impl std::fmt::Debug for KwCallCacheEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KwCallCacheEntry::Simple(entry) => {
                write!(
                    f,
                    "Simple {{ npos: {}, slots: {:?} }}",
                    entry.npos, entry.slots
                )
            }
            KwCallCacheEntry::Variadic(entry) => {
                write!(
                    f,
                    "Variadic {{ npos: {}, slots: {:?} }}",
                    entry.npos, entry.slots
                )
            }
            KwCallCacheEntry::Fallback => write!(f, "Fallback"),
            KwCallCacheEntry::ExSimple(entry) => {
                write!(
                    f,
                    "ExSimple {{ npos: {}, keyset: {:?}, slots: {:?} }}",
                    entry.npos, entry.keyset, entry.slots
                )
            }
            KwCallCacheEntry::ExArgs(entry) => {
                write!(
                    f,
                    "ExArgs {{ total_pos: {}, keyset: {:?}, slots: {:?} }}",
                    entry.total_pos, entry.keyset, entry.slots
                )
            }
            KwCallCacheEntry::ExArgsVariadic { .. } => write!(f, "ExArgsVariadic"),
        }
    }
}
