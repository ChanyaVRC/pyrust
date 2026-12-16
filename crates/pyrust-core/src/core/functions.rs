#[derive(Debug, Clone)]
pub struct UserFunctionParam {
    pub name: crate::Symbol,
    pub is_args: bool,
    pub is_kwargs: bool,
    pub is_keyword_only: bool,
    pub is_positional_only: bool,
    /// Index into [`UserFunctionParams::defaults`] when this parameter carries
    /// a compile-time default expression, or [`Self::NO_DEFAULT`] (`u16::MAX`).
    pub default_slot: u16,
}

impl UserFunctionParam {
    /// Sentinel [`Self::default_slot`] indicating no compile-time default.
    pub const NO_DEFAULT: u16 = u16::MAX;
}

/// Precomputed bind target for a parameter, resolved once at compile time
/// (issue #1918).  The parameter→register mapping is static per function, so
/// the call path can bind each positional argument by a direct slot lookup
/// instead of hashing the parameter name into `local_index` (and linearly
/// scanning `cell_vars`) on every call.
///
/// `param_binds[i]` is the target for `params[i]`:
/// - `Reg(r)` → write the bound value into register `r`.
/// - `Cell(idx)` → the parameter is a cell variable; write directly into
///   `cells[idx]` in O(1) (issue #452 / #2348).
/// - `None` → the parameter has no local slot (an unused `*args` / `**kwargs`
///   placeholder); nothing to bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamBind {
    Reg(u32),
    Cell(u16),
    None,
}

/// Discriminator for `UserFunction` semantics.  `@classmethod` and
/// `@staticmethod` decorators produce a UserFunction whose body Rc-shares
/// with the original, distinguished only by this tag — no wrapper variant.
/// `Builtin` is the relocated form of the former `Opaque::BuiltinFunction`
/// variant: a Rust built-in dispatched by name (`len`, `print`, …).  Same
/// representable state as the old variant, but unified into the function
/// value's kind tag so `Opaque` shrinks by one variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserFunctionKind {
    #[default]
    Regular,
    ClassMethod,
    StaticMethod,
    Builtin(&'static str),
}

/// Boxed `f.__name__` / `f.__qualname__` overrides (#2256).  Held behind an
/// `Option<Box<…>>` on `UserFunction` so the common case (no override) costs a
/// single null pointer rather than two inline `RefCell<Option<String>>`.
#[derive(Debug, Clone, Default)]
pub struct FnNameOverrides {
    pub name: Option<String>,
    pub qualname: Option<String>,
    /// PEP 695 `f.__type_params__` (always a tuple) once a generic `def`
    /// populated it or user code assigned it; `None` reads as `()`.  Kept in
    /// this rarely-allocated box rather than `f.__dict__`, where CPython never
    /// shows it.
    pub type_params: Option<Value>,
    /// The exact `code` object a `types.FunctionType(code, ...)` call was
    /// given, so `f.__code__ is code` holds (CPython stores the object).
    /// `None` reads the lazily cached object built from the compiled body.
    pub code_object: Option<Value>,
    /// The `closure` tuple a `types.FunctionType(..., closure)` call was
    /// given (CPython stores the object, so `f.__closure__ is closure`).
    pub closure: Option<Value>,
    /// Snapshot of `globals["__builtins__"]` captured at function creation
    /// time when it differs from the interpreter's canonical `builtins` module
    /// (CPython `PyFunctionObject.func_builtins`, issue #3959).  `None` reads
    /// the standard `builtins.__dict__` lazily on access.
    pub builtins: Option<Value>,
    /// Rebound call target created by `f.__code__ = new_code` (#3960).
    /// Carries the new code object's `FnCode`, parameter layout, and local
    /// slot tables while sharing `f`'s defining globals, closure cells,
    /// defaults, and identity metadata.  `None` for ordinary functions.
    pub rebound_target: Option<Rc<UserFunction>>,
}

/// Lazily-boxed per-object overrides for `f.__defaults__` / `f.__kwdefaults__`
/// (#2395).  Each slot uses three states encoded in a single `Value`:
/// - `unset()` — not overridden; the binder/getter falls back to the
///   compile-time `params[].default` values.
/// - `none()`  — explicitly cleared (`f.__defaults__ = None` or `del`).
/// - tuple/dict — the reassigned value, observed verbatim by `__defaults__` /
///   `__kwdefaults__` reads and applied by the call binder.
///
/// `unset()` is never a user-visible value, so it is unambiguous as the
/// "not overridden" marker.
#[derive(Debug, Clone)]
pub struct DefaultsOverride {
    pub defaults: Value,
    pub kwdefaults: Value,
}

impl Default for DefaultsOverride {
    fn default() -> Self {
        DefaultsOverride {
            defaults: Value::unset(),
            kwdefaults: Value::unset(),
        }
    }
}

const POOL_PENDING_ANNOTS_CAP: usize = 16;
const POOL_FN_DEFAULTS_CAP: usize = 16;

thread_local! {
    // Pool preserves the `Box` heap allocation itself so reuse avoids malloc/free.
    #[allow(clippy::vec_box)]
    static POOL_PENDING_ANNOTS: RefCell<Vec<Box<PendingAnnotations>>> =
        const { RefCell::new(Vec::new()) };
    #[allow(clippy::vec_box)]
    static POOL_FN_DEFAULTS: RefCell<Vec<Box<smallvec::SmallVec<[Value; 4]>>>> =
        const { RefCell::new(Vec::new()) };
}

/// Pending (unmaterialized) function annotations captured at `MakeFunction`
/// time (#4149).
///
/// `keys` shares the prototype's pre-allocated `Rc<[Value]>` key slice (0
/// string allocations per closure, including `"return"`); `vals` stores the
/// evaluated annotation values in declaration order (`SmallVec<[Value; 4]>`
/// stays inline for up to 4 annotations).
#[derive(Debug)]
pub struct PendingAnnotations {
    pub keys: Option<Rc<[Value]>>,
    pub vals: smallvec::SmallVec<[Value; 4]>,
}

#[inline(never)]
fn alloc_pending_annotations(keys: Rc<[Value]>) -> Box<PendingAnnotations> {
    let mut boxed = POOL_PENDING_ANNOTS
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            Box::new(PendingAnnotations {
                keys: None,
                vals: smallvec::SmallVec::new(),
            })
        });
    debug_assert!(boxed.vals.is_empty());
    debug_assert!(boxed.keys.is_none());
    boxed.keys = Some(keys);
    boxed
}

#[inline(never)]
fn recycle_pending_annotations(mut boxed: Box<PendingAnnotations>) {
    // Drop owned Values and key slice BEFORE touching TLS so any re-entrant
    // finalizer triggered during element drops never observes a borrowed pool.
    boxed.vals.clear();
    if boxed.vals.spilled() {
        boxed.vals = smallvec::SmallVec::new();
    }
    boxed.keys = None;
    let _ = POOL_PENDING_ANNOTS.try_with(|pool| {
        if let Ok(mut p) = pool.try_borrow_mut()
            && p.len() < POOL_PENDING_ANNOTS_CAP
        {
            p.push(boxed);
        }
    });
}

/// Owned handle to a pooled `Box<PendingAnnotations>` that returns its box to
/// `POOL_PENDING_ANNOTS` on drop (after clearing all held `Value`s and keys).
#[derive(Debug)]
pub struct PooledPendingAnnotations(Option<Box<PendingAnnotations>>);

impl PooledPendingAnnotations {
    #[inline(always)]
    pub fn as_ref_inner(&self) -> Option<&PendingAnnotations> {
        self.0.as_deref()
    }
}

impl std::ops::Deref for PooledPendingAnnotations {
    type Target = PendingAnnotations;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        self.0
            .as_deref()
            .expect("PooledPendingAnnotations only empty during Drop")
    }
}

impl std::ops::DerefMut for PooledPendingAnnotations {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
            .as_deref_mut()
            .expect("PooledPendingAnnotations only empty during Drop")
    }
}

impl Drop for PooledPendingAnnotations {
    fn drop(&mut self) {
        if let Some(boxed) = self.0.take() {
            recycle_pending_annotations(boxed);
        }
    }
}

/// Lazily materialized `f.__annotations__` state (#4149).
///
/// - `Empty`: unannotated function (or reset via `f.__annotations__ = None` /
///   `del f.__annotations__`).
/// - `Pending`: evaluated annotation values captured by `MakeFunction` without
///   allocating or hashing a `PyDict`. Materialized into a pooled `PyDict` on
///   first `f.__annotations__` read or `gc.get_referents(f)`, and traversed
///   directly during cyclic GC collection.
/// - `Materialized`: live `Value::dict(...)` object returned by repeated
///   `f.__annotations__` reads (preserving `f.__annotations__ is f.__annotations__`).
#[derive(Debug, Default)]
pub enum UserFunctionAnnotations {
    #[default]
    Empty,
    Pending(PooledPendingAnnotations),
    Materialized(Value),
}

impl UserFunctionAnnotations {
    #[inline(always)]
    pub const fn empty() -> Self {
        Self::Empty
    }

    /// Capture pending annotation values directly from a validated register
    /// slice into a pooled `Box<PendingAnnotations>` (#4149).
    #[inline(never)]
    pub fn pending_from_slice(keys: Rc<[Value]>, vals: &[Value]) -> Self {
        debug_assert_eq!(keys.len(), vals.len());
        let mut boxed = alloc_pending_annotations(keys);
        boxed.vals.extend(vals.iter().cloned());
        Self::Pending(PooledPendingAnnotations(Some(boxed)))
    }
}

impl Clone for UserFunctionAnnotations {
    fn clone(&self) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::Pending(pooled) => match pooled.keys.as_ref() {
                Some(keys) => Self::pending_from_slice(Rc::clone(keys), &pooled.vals),
                None => Self::Empty,
            },
            Self::Materialized(val) => Self::Materialized(val.clone()),
        }
    }
}

#[inline(never)]
fn alloc_boxed_defaults(vals: &[Value]) -> Box<smallvec::SmallVec<[Value; 4]>> {
    let mut boxed = POOL_FN_DEFAULTS
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
        .unwrap_or_else(|| Box::new(smallvec::SmallVec::new()));
    debug_assert!(boxed.is_empty());
    boxed.extend(vals.iter().cloned());
    boxed
}

#[inline(never)]
fn recycle_boxed_defaults(mut boxed: Box<smallvec::SmallVec<[Value; 4]>>) {
    // Drop owned Values BEFORE touching TLS to keep finalizer re-entrancy safe.
    boxed.clear();
    if boxed.spilled() {
        *boxed = smallvec::SmallVec::new();
    }
    let _ = POOL_FN_DEFAULTS.try_with(|pool| {
        if let Ok(mut p) = pool.try_borrow_mut()
            && p.len() < POOL_FN_DEFAULTS_CAP
        {
            p.push(boxed);
        }
    });
}

/// Owned handle to a pooled `Box<SmallVec<[Value; 4]>>` recycled on drop.
#[derive(Debug)]
pub struct PooledDefaultsBox(Option<Box<smallvec::SmallVec<[Value; 4]>>>);

impl PooledDefaultsBox {
    #[inline(always)]
    fn as_slice(&self) -> &[Value] {
        self.0.as_deref().map_or(&[], smallvec::SmallVec::as_slice)
    }
}

impl Drop for PooledDefaultsBox {
    fn drop(&mut self) {
        if let Some(boxed) = self.0.take() {
            recycle_boxed_defaults(boxed);
        }
    }
}

/// Compact per-function storage for evaluated compile-time default values
/// (#4149).
///
/// - 0..=2 defaults stay completely inline (zero TLS, zero heap allocation,
///   zero pointer chase).
/// - 3..=4 defaults use a TLS-pooled `Box<SmallVec<[Value; 4]>>` (zero heap
///   allocation in loops while keeping `UserFunction <= 288 B`).
/// - 5+ defaults spill cleanly inside the `SmallVec`.
#[derive(Debug, Default)]
pub enum UserFunctionDefaults {
    #[default]
    Empty,
    Inline1(Value),
    Inline2([Value; 2]),
    Boxed(PooledDefaultsBox),
}

impl UserFunctionDefaults {
    #[inline(always)]
    pub const fn empty() -> Self {
        Self::Empty
    }

    #[inline]
    pub fn from_slice(vals: &[Value]) -> Self {
        match vals {
            [] => Self::Empty,
            [a] => Self::Inline1(a.clone()),
            [a, b] => Self::Inline2([a.clone(), b.clone()]),
            _ => Self::Boxed(PooledDefaultsBox(Some(alloc_boxed_defaults(vals)))),
        }
    }

    #[inline(always)]
    pub fn as_slice(&self) -> &[Value] {
        match self {
            Self::Empty => &[],
            Self::Inline1(a) => std::slice::from_ref(a),
            Self::Inline2(pair) => pair.as_slice(),
            Self::Boxed(pooled) => pooled.as_slice(),
        }
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }
}

impl Clone for UserFunctionDefaults {
    fn clone(&self) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::Inline1(a) => Self::Inline1(a.clone()),
            Self::Inline2([a, b]) => Self::Inline2([a.clone(), b.clone()]),
            Self::Boxed(pooled) => Self::Boxed(PooledDefaultsBox(Some(alloc_boxed_defaults(
                pooled.as_slice(),
            )))),
        }
    }
}

/// Immutable parameter descriptors shared via `Rc<[UserFunctionParam]>` paired
/// with compact per-function default values (#4134, #4149).
///
/// Every prototype (with or without defaults) shares its immutable `meta` slice
/// across all closures; per-function default values live in `defaults` with
/// zero heap allocation for `<= 4` defaults. Per-function `f.__defaults__` /
/// `f.__kwdefaults__` mutations live in `defaults_override` and never mutate
/// `params` in place.
///
/// Implements `Deref<Target = [UserFunctionParam]>` and `IntoIterator` over
/// `meta` so existing read sites keep slice indexing and iteration unchanged.
#[derive(Debug, Clone)]
pub struct UserFunctionParams {
    pub meta: Rc<[UserFunctionParam]>,
    pub defaults: UserFunctionDefaults,
}

impl UserFunctionParams {
    #[inline]
    pub fn empty() -> Self {
        Self {
            meta: Rc::from([]),
            defaults: UserFunctionDefaults::Empty,
        }
    }

    #[inline]
    pub fn from_meta(meta: Rc<[UserFunctionParam]>) -> Self {
        Self {
            meta,
            defaults: UserFunctionDefaults::Empty,
        }
    }

    #[inline]
    pub fn with_meta_and_defaults(
        meta: Rc<[UserFunctionParam]>,
        defaults: UserFunctionDefaults,
    ) -> Self {
        Self { meta, defaults }
    }

    #[inline]
    pub fn from_vec(params: Vec<UserFunctionParam>) -> Self {
        Self {
            meta: Rc::from(params),
            defaults: UserFunctionDefaults::Empty,
        }
    }

    /// Share the immutable parameter metadata while clearing compile-time
    /// default values (used by `types.FunctionType` / `f.__code__` rebinding).
    #[inline]
    pub fn without_defaults(&self) -> Self {
        Self {
            meta: Rc::clone(&self.meta),
            defaults: UserFunctionDefaults::Empty,
        }
    }

    /// Return the compile-time default value for parameter `param_idx`, if any.
    #[inline(always)]
    pub fn default_at(&self, param_idx: usize) -> Option<&Value> {
        let slot = self.meta.get(param_idx)?.default_slot;
        if slot == UserFunctionParam::NO_DEFAULT {
            return None;
        }
        self.defaults.as_slice().get(slot as usize)
    }

    /// Return `true` if parameter `param_idx` carries a compile-time default.
    #[inline(always)]
    pub fn has_default_at(&self, param_idx: usize) -> bool {
        self.default_at(param_idx).is_some()
    }
}

impl Default for UserFunctionParams {
    #[inline]
    fn default() -> Self {
        Self::empty()
    }
}

impl From<Vec<UserFunctionParam>> for UserFunctionParams {
    #[inline]
    fn from(params: Vec<UserFunctionParam>) -> Self {
        Self::from_vec(params)
    }
}

impl From<Rc<[UserFunctionParam]>> for UserFunctionParams {
    #[inline]
    fn from(meta: Rc<[UserFunctionParam]>) -> Self {
        Self::from_meta(meta)
    }
}

impl FromIterator<UserFunctionParam> for UserFunctionParams {
    #[inline]
    fn from_iter<T: IntoIterator<Item = UserFunctionParam>>(iter: T) -> Self {
        Self::from_meta(Rc::from_iter(iter))
    }
}

impl std::ops::Deref for UserFunctionParams {
    type Target = [UserFunctionParam];

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.meta
    }
}

impl<'a> IntoIterator for &'a UserFunctionParams {
    type Item = &'a UserFunctionParam;
    type IntoIter = std::slice::Iter<'a, UserFunctionParam>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.meta.iter()
    }
}

/// Immutable cold per-prototype metadata shared via `Rc<FnColdMeta>` between
/// `FnProto` and every `UserFunction` instantiated from it (#4134).
///
/// Grouping these 6 cold fields cuts `MakeFunction` from 6 separate `Rc::clone`
/// bumps down to 1 and trims `UserFunction` by 56 bytes while keeping hot call
/// fields (`precompiled_code`, `param_binds`, `params`, `trampoline_arity`,
/// `env`, `closure_cells`) directly on `UserFunction` for zero extra indirection.
#[derive(Debug, Clone)]
pub struct FnColdMeta {
    /// The bare function name as declared.  Used for self-recursive slot lookup
    /// and error messages.  Do not mutate through this field; user code that
    /// assigns `f.__name__ = "x"` writes to `name_overrides` instead.
    pub name: Rc<str>,
    /// Fully-qualified compile-time name (e.g. `"outer.<locals>.inner"`).
    /// Exposed as `f.__qualname__`.  User code that assigns `f.__qualname__ = "x"`
    /// writes to `name_overrides` instead.
    pub qualname: Rc<str>,
    pub local_names: NameSet,
    pub local_index: Rc<HashMap<String, u32>>,
    pub global_names: NameSet,
    pub nonlocal_names: NameSet,
}

impl FnColdMeta {
    /// Build a `FnColdMeta` with empty local/global/nonlocal tables.
    pub fn empty(name: impl Into<Rc<str>>, qualname: impl Into<Rc<str>>) -> Self {
        Self {
            name: name.into(),
            qualname: qualname.into(),
            local_names: Rc::new(HashSet::new()),
            local_index: Rc::new(HashMap::new()),
            global_names: Rc::new(HashSet::new()),
            nonlocal_names: Rc::new(HashSet::new()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UserFunction {
    /// Globally unique identity for fn_cache keying — stable across Rc drops/reallocations.
    pub id: u64,
    pub kind: UserFunctionKind,
    /// Shared immutable cold prototype metadata (`name`, `qualname`,
    /// `local_names`, `local_index`, `global_names`, `nonlocal_names`),
    /// exposed directly on `UserFunction` via `Deref<Target = FnColdMeta>` (#4134).
    /// User overrides for `f.__name__` / `f.__qualname__` live in `name_overrides`
    /// and never mutate this shared `Rc<FnColdMeta>`.
    pub cold_meta: Rc<FnColdMeta>,
    /// Lazily-boxed user overrides for `f.__name__` / `f.__qualname__` (#2256).
    /// `None` (the common case — virtually every function and closure) falls back
    /// to `name` / `qualname` and costs one pointer instead of two inline
    /// `RefCell<Option<String>>` (64 bytes), trimming `UserFunction` per object;
    /// the `Box` is allocated only when user code actually reassigns one of these
    /// dunders.  Access via `effective_name` / `effective_qualname` /
    /// `set_user_name` / `set_user_qualname`.
    pub name_overrides: RefCell<Option<Box<FnNameOverrides>>>,
    /// `f.__module__` — the defining globals' `__name__` captured at creation
    /// (CPython's `PyFunction_New`, #4039): `MakeFunction` and
    /// `types.FunctionType` store `globals["__name__"]` verbatim (any object),
    /// or `Value::none()` when the key is absent.  The capture shares the
    /// namespace's `Value`, so no per-closure heap `String` is allocated
    /// (#2256).  User code may assign any value; `del f.__module__` stores
    /// `Value::none()`.
    ///
    /// The `Value::unset()` sentinel remains only for synthetic functions that
    /// have no defining globals (interned builtin stubs, internal templates):
    /// read through `module_value()` / `module_value_with_default()`, never
    /// `module.borrow()` directly, so the sentinel resolves to its default.
    pub module: RefCell<Value>,
    /// `f.__doc__` — the function's docstring, or `None` if absent (or stripped
    /// under `optimize >= 2`).  Populated at function creation time from the
    /// compiled `FnProto::docstring`.  User code may assign any value;
    /// `del f.__doc__` resets it to `None`.
    pub doc: RefCell<Value>,
    /// Arbitrary dynamic attributes set by user code (`f.x = v`).
    /// Exposed as `f.__dict__`.  Stored as a `Value::dict` wrapped in
    /// `Rc<RefCell<...>>` so that:
    ///   1. `get_attr("__dict__")` returns the **live** dict object (CPython
    ///      semantics: mutations through the returned dict propagate back to
    ///      the function).
    ///   2. `f.__dict__ = new_dict` replaces the inner Value via
    ///      `*attrs.borrow_mut() = new_dict_value`.
    ///   3. Bound-method copies and `@classmethod`/`@staticmethod` wrappers
    ///      share the same `Rc` (same as before) so they all see the same dict.
    ///
    /// Initialized lazily on first use (`None` means no attrs have been set
    /// yet).  The `RefCell` provides interior mutability so that
    /// `get_attr("__dict__")` can initialize the dict through a shared
    /// `Rc<UserFunction>` without requiring `&mut self`.
    pub attrs: RefCell<Option<Rc<RefCell<Value>>>>,
    /// `f.__annotations__` — lazily materialized annotation state (#4149).
    ///
    /// Populated at function-definition time (matching CPython's runtime
    /// evaluation semantics) as [`UserFunctionAnnotations::Pending`] without
    /// allocating or hashing a `PyDict`, and materialized into a pooled
    /// `Value::dict(...)` on first `f.__annotations__` access or
    /// `gc.get_referents(f)` so repeated reads return the *same* dict object
    /// (`f.__annotations__ is f.__annotations__`).
    pub annotations: RefCell<UserFunctionAnnotations>,
    /// Lazily-boxed per-object overrides for `f.__defaults__` /
    /// `f.__kwdefaults__` (#2395).  `None` (the common case — virtually every
    /// function/closure) costs a single null pointer and leaves the binder
    /// reading the compile-time `params[].default` values, so the hot call path
    /// is unaffected (an inline form regressed plain calls via the larger
    /// `UserFunction`, the #2256 size landmine).  The box is allocated only when
    /// user code reassigns/deletes one of these slots.  Access through
    /// `defaults_value` / `kwdefaults_value` / `positional_default` /
    /// `kwonly_default` / `set_defaults_override` / `set_kwdefaults_override`.
    pub defaults_override: RefCell<Option<Box<DefaultsOverride>>>,
    pub params: UserFunctionParams,
    /// Precomputed bind target for each parameter (parallel to `params`),
    /// resolved once at compile time so the call path binds positional args by
    /// direct register index rather than hashing the parameter name on every
    /// call (issue #1918).  Shared via `Rc` across all instances of the same
    /// function prototype.
    pub param_binds: Rc<Vec<ParamBind>>,
    /// Number of ordinary parameters that accept a positional argument.
    ///
    /// `CallMemo` probes this on every cache hit. Keeping the immutable count
    /// beside the binding plan avoids rescanning all parameter flags in that
    /// hot path, while still requiring every such argument to be supplied so
    /// mutable `__defaults__` state cannot be omitted from the memo key.
    pub memo_positional_parameter_count: u16,
    /// Precomputed VM call-trampoline gate (#3159).
    ///
    /// Holds the positional parameter count (the *maximum* number of positional
    /// arguments a trampolined call may supply) when this function is eligible
    /// for the in-loop Python→Python trampoline (`Regular`, no
    /// `*args`/`**kwargs`/keyword-only parameters, and precompiled
    /// non-generator, non-coroutine, exception-handler-free, own-cell-free
    /// bytecode; `for` loops are allowed, #3377, and so are `global`
    /// declarations, #3423), or
    /// [`Self::TRAMPOLINE_INELIGIBLE`] (`u16::MAX`) otherwise. Since call-site
    /// `argc <= 256 < u16::MAX`, an exact-arity call
    /// (`nsupplied == trampoline_arity`) is a single integer comparison; a call
    /// omitting trailing defaulted parameters (`nsupplied < trampoline_arity`)
    /// has its omitted defaults checked and bound at call time from
    /// `params[].default` (#3381), declining when `f.__defaults__` was
    /// reassigned or deleted.
    pub trampoline_arity: std::cell::Cell<u16>,
    /// Precomputed bind target for the function's own name (the self-reference
    /// register used by recursive calls), or `None` when the name has no local
    /// slot / is a cell var.  Avoids a per-call `local_index` hash + `cell_vars`
    /// scan for the recursion self-bind.
    pub self_bind: Option<u32>,
    /// Defining namespace (`Namespace`-backed `Environment`: module, class, or
    /// PEP 695 type-param scope). Never an enclosing function call's `Environment`
    /// (issue #452).
    pub env: EnvRef,
    /// Captured enclosing cell slots in `co_freevars` order (issues #452 / #2348).
    /// Inline for 0–2 captures (zero heap allocation for the common closure).
    pub closure_cells: smallvec::SmallVec<[crate::CellSlot; 2]>,
    /// True when a call to this function may have its result *cached and reused*
    /// for equal arguments — read by the VM's `CallMemo` result cache
    /// (`vm.rs::Insn::CallMemo`).  More permissive than DCE-purity: a benign
    /// raise or user dunder dispatch is acceptable because the cache only fires
    /// for all-integer arguments and a scalar result (issue #2523).  Copied from
    /// the function's `FnProto::is_memo_pure`.
    pub is_memo_pure: std::cell::Cell<bool>,
    /// `types.coroutine` marks a generator *function* in place while returning
    /// that exact function object.  The marker belongs to this function
    /// instance rather than its shared compiled code: CPython replaces only
    /// the decorated function's `__code__`, so sibling closures compiled from
    /// the same prototype must remain ordinary generators.
    pub iterable_coroutine: std::cell::Cell<bool>,
    /// Set to `true` once `f.__code__ = new_code` rebinds this function's
    /// executable body (#3960).  Lives in existing bool alignment padding (0
    /// bytes added to `UserFunction`) so call-path fast gates can reject
    /// rebound functions with a single byte load.
    pub code_rebound: std::cell::Cell<bool>,
    /// GC registry back-link (U14b). Construct with `GcLink::new()`; the
    /// interpreter tracks Python functions in `exec_make_function`, and the
    /// weakref-notifying `Drop` in `weakref_support.rs` untracks them.
    pub gc: GcLink,
    pub precompiled_code: Option<Rc<dyn Any>>,
    /// When `kind` is `StaticMethod` or `ClassMethod`, holds the original
    /// wrapped function `Rc` so that `sm.__func__` can return the exact same
    /// object that was passed to `staticmethod(f)` / `classmethod(f)`, preserving
    /// `sm.__func__ is f` identity.  `None` for `Regular` and `Builtin` functions.
    pub wrapped_func: Option<Rc<UserFunction>>,
}

impl std::ops::Deref for UserFunction {
    type Target = FnColdMeta;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.cold_meta
    }
}

impl std::ops::DerefMut for UserFunction {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        Rc::make_mut(&mut self.cold_meta)
    }
}

impl UserFunction {
    /// Sentinel value for [`Self::trampoline_arity`] indicating that this
    /// function cannot enter the VM call trampoline (#3159).
    pub const TRAMPOLINE_INELIGIBLE: u16 = u16::MAX;

    /// High bit (bit 15) of [`Self::trampoline_arity`] marking a positional
    /// `*args`-bearing trampoline-eligible callee (#4144, #4149): `nfixed`
    /// fixed positional parameters (`0..TRAMPOLINE_PLAIN_LIMIT`) followed by
    /// `*args` (and optionally `**kwargs` when [`Self::TRAMPOLINE_VARKW_FLAG`]
    /// is also set; no keyword-only parameters, no own cells, no exception
    /// handlers, non-generator, non-coroutine).
    pub const TRAMPOLINE_VARARGS_FLAG: u16 = 0x8000;

    /// Bit 13 of [`Self::trampoline_arity`] marking a `**kwargs`-bearing
    /// trampoline-eligible callee (#4149): `nfixed` fixed positional parameters
    /// optionally followed by `*args` (when [`Self::TRAMPOLINE_VARARGS_FLAG`]
    /// is also set) and `**kwargs` as the final parameter (no keyword-only
    /// parameters, no own cells, no exception handlers, non-generator,
    /// non-coroutine).
    pub const TRAMPOLINE_VARKW_FLAG: u16 = 0x2000;

    /// Upper bound (exclusive) on plain positional [`Self::trampoline_arity`]
    /// values: any value `< TRAMPOLINE_PLAIN_LIMIT` is a plain positional
    /// callee with `nfixed = raw`, while values `>= TRAMPOLINE_PLAIN_LIMIT`
    /// carry variadic flag bits or [`Self::TRAMPOLINE_INELIGIBLE`].
    pub const TRAMPOLINE_PLAIN_LIMIT: u16 = Self::TRAMPOLINE_VARKW_FLAG;

    /// Mask extracting `nfixed` from a variadic-flagged
    /// [`Self::trampoline_arity`] value (#4144, #4149).
    pub const TRAMPOLINE_ARITY_MASK: u16 = 0x1FFF;

    /// `f.__name__`: the user override (`f.__name__ = …`) when set, else the
    /// declared `name` (#2256).
    pub fn effective_name(&self) -> String {
        match self.name_overrides.borrow().as_deref() {
            Some(FnNameOverrides { name: Some(n), .. }) => n.clone(),
            _ => self.name.to_string(),
        }
    }

    /// `f.__qualname__`: the user override when set, else the declared `qualname`.
    pub fn effective_qualname(&self) -> String {
        match self.name_overrides.borrow().as_deref() {
            Some(FnNameOverrides {
                qualname: Some(q), ..
            }) => q.clone(),
            _ => self.qualname.to_string(),
        }
    }

    /// Assign `f.__name__` (allocates the overrides box on first use).
    pub fn set_user_name(&self, name: String) {
        let rebound = {
            let mut slot = self.name_overrides.borrow_mut();
            let ov = slot.get_or_insert_with(Box::<FnNameOverrides>::default);
            ov.name = Some(name.clone());
            ov.rebound_target.clone()
        };
        if let Some(target) = rebound {
            target.set_user_name(name);
        }
    }

    /// `f.__module__` — the module name in which the function was defined.
    ///
    /// Returns the stored value; only the `unset()` sentinel of a synthetic
    /// function without defining globals resolves to `default` (`None` when
    /// `default` is `None`).  An explicit `del f.__module__` stores
    /// `Value::none()` (which is *not* `unset`), so this returns `None`
    /// afterwards.
    pub fn module_value_with_default(&self, default: Option<&str>) -> Value {
        let cur = self.module.borrow();
        if cur.is_unset() {
            default.map_or_else(Value::none, Value::string)
        } else {
            cur.clone()
        }
    }

    /// User-function convenience wrapper: functions built by `MakeFunction` or
    /// `types.FunctionType` always carry their captured `__module__` (#4039),
    /// so the `"__main__"` default applies only to synthetic functions.
    /// Native builtins instead pass their registry-owned declaring module to
    /// [`Self::module_value_with_default`].
    pub fn module_value(&self) -> Value {
        self.module_value_with_default(Some("__main__"))
    }

    /// Assign `f.__qualname__` (allocates the overrides box on first use).
    pub fn set_user_qualname(&self, qualname: String) {
        let rebound = {
            let mut slot = self.name_overrides.borrow_mut();
            let ov = slot.get_or_insert_with(Box::<FnNameOverrides>::default);
            ov.qualname = Some(qualname.clone());
            ov.rebound_target.clone()
        };
        if let Some(target) = rebound {
            target.set_user_qualname(qualname);
        }
    }

    /// `f.__type_params__`: the stored PEP 695 tuple, or `()` for a function
    /// that never had one.
    pub fn type_params_value(&self) -> Value {
        match self.name_overrides.borrow().as_deref() {
            Some(FnNameOverrides {
                type_params: Some(tuple),
                ..
            }) => tuple.clone(),
            _ => Value::tuple(Vec::new()),
        }
    }

    /// Store `f.__type_params__`; the caller has validated that `tuple` is a
    /// tuple (or tuple subclass) instance.
    pub fn set_type_params(&self, tuple: Value) {
        self.name_overrides
            .borrow_mut()
            .get_or_insert_with(Box::<FnNameOverrides>::default)
            .type_params = Some(tuple);
    }

    /// The `code` object recorded by `types.FunctionType(code, ...)`, if any.
    pub fn code_object_override(&self) -> Option<Value> {
        self.name_overrides
            .borrow()
            .as_deref()
            .and_then(|overrides| overrides.code_object.clone())
    }

    /// Record the exact `code` object a function was constructed from.
    pub fn set_code_object_override(&self, code: Value) {
        self.name_overrides
            .borrow_mut()
            .get_or_insert_with(Box::<FnNameOverrides>::default)
            .code_object = Some(code);
    }

    /// Rebind `f.__code__` in place (#3960): store `code` as the returned code
    /// object and `target` as the effective call/layout target, while marking
    /// this function ineligible for trampoline / `CallMemo` / fast-bind caches.
    pub fn set_code_rebind(&self, code: Value, target: Rc<UserFunction>) {
        {
            let mut slot = self.name_overrides.borrow_mut();
            let ov = slot.get_or_insert_with(Box::<FnNameOverrides>::default);
            ov.code_object = Some(code);
            ov.rebound_target = Some(target);
        }
        self.trampoline_arity.set(Self::TRAMPOLINE_INELIGIBLE);
        self.is_memo_pure.set(false);
        self.code_rebound.set(true);
    }

    /// The rebound execution target installed by `f.__code__ = new_code`, if any.
    pub fn rebound_target(&self) -> Option<Rc<UserFunction>> {
        self.name_overrides
            .borrow()
            .as_deref()
            .and_then(|overrides| overrides.rebound_target.clone())
    }

    /// The effective `UserFunction` to invoke (following `f.__code__` rebinds).
    #[inline]
    pub fn effective_target(self: &Rc<Self>) -> Rc<Self> {
        if self.code_rebound.get()
            && let Some(target) = self.rebound_target()
        {
            return target;
        }
        Rc::clone(self)
    }

    /// The effective `precompiled_code` handle (following `f.__code__` rebinds).
    pub fn effective_precompiled_code(&self) -> Option<Rc<dyn Any>> {
        if self.code_rebound.get()
            && let Some(target) = self.rebound_target()
        {
            return target.precompiled_code.clone();
        }
        self.precompiled_code.clone()
    }

    /// Thin data pointer for `precompiled_code` without invoking
    /// `<dyn Any>::type_id()` (#4167).
    ///
    /// Returns `None` when `precompiled_code` is absent. Callers that cast the
    /// returned pointer back to `&crate::bytecode::FnCode` rely on the
    /// workspace invariant that every `Some` value stored in
    /// `UserFunction::precompiled_code` is an `Rc<crate::bytecode::FnCode>`.
    #[inline(always)]
    pub fn precompiled_code_data_ptr(&self) -> Option<*const ()> {
        self.precompiled_code
            .as_deref()
            .map(|any| any as *const dyn Any as *const ())
    }

    /// Set `iterable_coroutine` and mirror to any rebound target.
    pub fn set_iterable_coroutine(&self, flag: bool) {
        self.iterable_coroutine.set(flag);
        if self.code_rebound.get()
            && let Some(target) = self.rebound_target()
        {
            target.iterable_coroutine.set(flag);
        }
    }

    /// Ensure both `__defaults__` and `__kwdefaults__` are snapshotted into
    /// `defaults_override` before rebinding `__code__`, so `f`'s existing
    /// defaults are preserved independently of the new code object's params.
    pub fn snapshot_defaults_for_rebind(&self) {
        if self.defaults_override_slot().is_unset() {
            let cur = self.defaults_value();
            self.set_defaults_override(cur);
        }
        if self.kwdefaults_override_slot().is_unset() {
            let cur = self.kwdefaults_value();
            self.set_kwdefaults_override(cur);
        }
    }

    /// The `closure` tuple recorded by `types.FunctionType(...)`, if any.
    pub fn closure_override(&self) -> Option<Value> {
        self.name_overrides
            .borrow()
            .as_deref()
            .and_then(|overrides| overrides.closure.clone())
    }

    /// Record the exact `closure` tuple a function was constructed from.
    pub fn set_closure_override(&self, closure: Value) {
        self.name_overrides
            .borrow_mut()
            .get_or_insert_with(Box::<FnNameOverrides>::default)
            .closure = Some(closure);
    }

    /// Captured custom `__builtins__` provider from function creation time, if
    /// it differed from the canonical `builtins` module.
    pub fn builtins_override(&self) -> Option<Value> {
        self.name_overrides
            .borrow()
            .as_deref()
            .and_then(|overrides| overrides.builtins.clone())
    }

    /// Record a non-default `__builtins__` provider captured at function
    /// creation time (`def`, `lambda`, or `types.FunctionType`).
    pub fn set_builtins_override(&self, builtins: Value) {
        self.name_overrides
            .borrow_mut()
            .get_or_insert_with(Box::<FnNameOverrides>::default)
            .builtins = Some(builtins);
    }

    /// `f.__annotations__` — the function's annotation dict.
    ///
    /// Lazily materialised (#2256, #4149): both unannotated (`Empty`) and
    /// annotated (`Pending`) functions defer `PyDict` creation until first
    /// `f.__annotations__` access (or `gc.get_referents(f)` for `Pending`),
    /// storing the materialized `Value::dict(...)` back so repeated reads
    /// return the exact same object (`f.__annotations__ is f.__annotations__`).
    pub fn annotations_value(&self) -> Value {
        {
            let cur = self.annotations.borrow();
            if let UserFunctionAnnotations::Materialized(ref dict) = *cur {
                return dict.clone();
            }
        }
        self.materialize_annotations_cold()
    }

    #[inline(never)]
    fn materialize_annotations_cold(&self) -> Value {
        let prev = self.annotations.replace(UserFunctionAnnotations::Empty);
        let dict = match prev {
            UserFunctionAnnotations::Empty => {
                match Value::dict_presized_with(0, true, |_| Ok::<(), std::convert::Infallible>(()))
                {
                    Ok(dict) => dict,
                    Err(never) => match never {},
                }
            }
            UserFunctionAnnotations::Materialized(v) => v,
            UserFunctionAnnotations::Pending(mut pooled) => {
                let len = pooled.vals.len();
                let dict = match Value::dict_presized_with(len, true, |d| {
                    let PendingAnnotations { keys, vals } = &mut *pooled;
                    if let Some(keys) = keys.as_ref() {
                        debug_assert_eq!(keys.len(), vals.len());
                        for (k, v) in keys.iter().zip(vals.drain(..)) {
                            d.insert(PyKey::Str(k.clone()), v);
                        }
                    }
                    Ok::<(), std::convert::Infallible>(())
                }) {
                    Ok(dict) => dict,
                    Err(never) => match never {},
                };
                drop(pooled);
                dict
            }
        };
        *self.annotations.borrow_mut() = UserFunctionAnnotations::Materialized(dict.clone());
        dict
    }

    /// Materialize pending annotations into a live dict if currently
    /// [`UserFunctionAnnotations::Pending`] (used by `gc.get_referents(f)`).
    /// Leaves [`UserFunctionAnnotations::Empty`] untouched so unannotated
    /// functions do not spuriously materialize `{}`.
    pub fn materialize_annotations_if_pending(&self) {
        let is_pending = self
            .annotations
            .try_borrow()
            .is_ok_and(|a| matches!(*a, UserFunctionAnnotations::Pending(_)));
        if is_pending {
            let _ = self.materialize_annotations_cold();
        }
    }

    /// Assign `f.__annotations__ = dict_value` (#4149), dropping any prior
    /// pending annotations outside the `RefCell` borrow.
    pub fn set_annotations(&self, dict_value: Value) {
        let prev = self
            .annotations
            .replace(UserFunctionAnnotations::Materialized(dict_value));
        drop(prev);
    }

    /// Reset `f.__annotations__` (`f.__annotations__ = None` or
    /// `del f.__annotations__`) to [`UserFunctionAnnotations::Empty`] (#4149).
    /// The next `f.__annotations__` read lazily allocates a fresh empty dict,
    /// matching CPython 3.12.3 identity and `gc.get_referents` semantics.
    pub fn reset_annotations(&self) {
        let prev = self.annotations.replace(UserFunctionAnnotations::Empty);
        drop(prev);
    }

    /// Indices into `params` of the positional-or-keyword parameters (i.e. the
    /// ones `f.__defaults__` aligns to): not `*args` / `**kwargs` and not
    /// keyword-only.  Positional-only params are included (their defaults are
    /// part of `__defaults__`), matching CPython.
    fn positional_param_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.params
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.is_args && !p.is_kwargs && !p.is_keyword_only)
            .map(|(i, _)| i)
    }

    /// The `f.__defaults__` override slot, or `unset()` when not overridden
    /// (#2395).  Reads the lazily-boxed `DefaultsOverride` without allocating.
    #[inline]
    fn defaults_override_slot(&self) -> Value {
        match self.defaults_override.borrow().as_deref() {
            Some(d) => d.defaults.clone(),
            None => Value::unset(),
        }
    }

    /// The `f.__kwdefaults__` override slot, or `unset()` when not overridden.
    #[inline]
    fn kwdefaults_override_slot(&self) -> Value {
        match self.defaults_override.borrow().as_deref() {
            Some(d) => d.kwdefaults.clone(),
            None => Value::unset(),
        }
    }

    /// Assign the `f.__defaults__` override (#2395).  `value` is a tuple (the
    /// reassigned defaults) or `None` (cleared); both observed by later calls and
    /// reads.  Allocates the box on first use.
    pub fn set_defaults_override(&self, value: Value) {
        self.defaults_override
            .borrow_mut()
            .get_or_insert_with(Box::<DefaultsOverride>::default)
            .defaults = value.clone();
        if self.code_rebound.get()
            && let Some(target) = self.rebound_target()
        {
            target.set_defaults_override(value);
        }
    }

    /// Assign the `f.__kwdefaults__` override (#2395).  `value` is a dict or
    /// `None`.  Allocates the box on first use.
    pub fn set_kwdefaults_override(&self, value: Value) {
        self.defaults_override
            .borrow_mut()
            .get_or_insert_with(Box::<DefaultsOverride>::default)
            .kwdefaults = value.clone();
        if self.code_rebound.get()
            && let Some(target) = self.rebound_target()
        {
            target.set_kwdefaults_override(value);
        }
    }

    /// `f.__defaults__` — the tuple of positional defaults, or `None`.  Honours a
    /// per-object override (`f.__defaults__ = …`) when present (#2395); otherwise
    /// collects the compile-time `params[].default` values in declaration order.
    pub fn defaults_value(&self) -> Value {
        let ov = self.defaults_override_slot();
        if !ov.is_unset() {
            // An override of `None` (or `del`) reports `None`; a tuple reports
            // itself verbatim (round-trips exactly what was assigned).
            return ov;
        }
        let defs: Vec<Value> = self
            .positional_param_indices()
            .filter_map(|i| self.params.default_at(i).cloned())
            .collect();
        if defs.is_empty() {
            Value::none()
        } else {
            Value::tuple(defs)
        }
    }

    /// `f.__kwdefaults__` — the dict of keyword-only defaults, or `None`.
    /// Honours a per-object override when present (#2395).
    pub fn kwdefaults_value(&self) -> Value {
        let ov = self.kwdefaults_override_slot();
        if !ov.is_unset() {
            return ov;
        }
        let mut d: PyDict = PyDict::default();
        for (i, p) in self.params.iter().enumerate() {
            if p.is_keyword_only
                && let Some(def) = self.params.default_at(i)
            {
                d.insert(PyKey::str_from(p.name), def.clone());
            }
        }
        if d.is_empty() {
            Value::none()
        } else {
            Value::dict(d)
        }
    }

    /// Resolve the default value bound to positional-or-keyword parameter
    /// `params[pi]` at call time, honouring an `f.__defaults__` override (#2395).
    ///
    /// With no override this is just `params.default_at(pi)` (one borrow + null
    /// check — the common case stays off the allocation path).  With an override
    /// tuple of length `n`, CPython aligns it to the *last n* positional params,
    /// so `params[pi]` receives a default only when its position among the
    /// positional params falls inside that trailing window.  An override of
    /// `None` removes all positional defaults.
    pub fn positional_default(&self, pi: usize) -> Option<Value> {
        let ov = self.defaults_override_slot();
        if ov.is_unset() {
            return self.params.default_at(pi).cloned();
        }
        let slice = ov.as_tuple()?; // override is `None` → no positional defaults
        // Position of `pi` among the positional params.
        let positions: smallvec::SmallVec<[usize; 8]> = self.positional_param_indices().collect();
        let j = positions.iter().position(|&idx| idx == pi)?;
        let npos = positions.len();
        // CPython aligns the override tuple to the *trailing* positional params:
        // param at positional index `j` maps to tuple index `len - npos + j`.
        // When `len <= npos` this is the leading params getting no default
        // (negative index → `None`); when `len > npos` it skips the *front* of
        // the tuple, so every positional param gets the value from the tail.
        let idx = slice.len() as isize - npos as isize + j as isize;
        if idx >= 0 {
            slice.get(idx as usize).cloned()
        } else {
            None
        }
    }

    /// Resolve the default bound to keyword-only parameter `params[pi]` at call
    /// time, honouring an `f.__kwdefaults__` override (#2395).
    pub fn kwonly_default(&self, pi: usize) -> Option<Value> {
        let param = self.params.get(pi)?;
        let ov = self.kwdefaults_override_slot();
        if ov.is_unset() {
            return self.params.default_at(pi).cloned();
        }
        ov.as_dict()
            .and_then(|d| d.get(&StrKey(&param.name)).cloned())
    }
}
