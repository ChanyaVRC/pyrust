#[derive(Debug, Clone)]
pub struct UserFunctionParam {
    pub name: crate::Symbol,
    pub default: Option<Value>,
    pub is_args: bool,
    pub is_kwargs: bool,
    pub is_keyword_only: bool,
    pub is_positional_only: bool,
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

/// Immutable parameter slice shared via `Rc<[UserFunctionParam]>` (#4134).
///
/// For default-free functions (`FnProto::static_params = Some(...)`),
/// `MakeFunction` clones a single `Rc` instead of allocating a fresh `Vec` and
/// rebuilding every `UserFunctionParam` on each closure creation.  Per-function
/// `f.__defaults__` / `f.__kwdefaults__` mutations live in `defaults_override`
/// and never mutate `params` in place.
///
/// Transparently wraps `Rc<[UserFunctionParam]>` so read sites keep slice
/// methods/indexing via `Deref<Target = [UserFunctionParam]>` and `for p in
/// &f.params` via `IntoIterator`.
#[derive(Debug, Clone)]
#[repr(transparent)]
pub struct UserFunctionParams(pub Rc<[UserFunctionParam]>);

impl UserFunctionParams {
    #[inline]
    pub fn empty() -> Self {
        Self(Rc::from([]))
    }

    #[inline]
    pub fn from_vec(params: Vec<UserFunctionParam>) -> Self {
        Self(Rc::from(params))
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
    fn from(params: Rc<[UserFunctionParam]>) -> Self {
        Self(params)
    }
}

impl FromIterator<UserFunctionParam> for UserFunctionParams {
    #[inline]
    fn from_iter<T: IntoIterator<Item = UserFunctionParam>>(iter: T) -> Self {
        Self(Rc::from_iter(iter))
    }
}

impl std::ops::Deref for UserFunctionParams {
    type Target = [UserFunctionParam];

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<'a> IntoIterator for &'a UserFunctionParams {
    type Item = &'a UserFunctionParam;
    type IntoIter = std::slice::Iter<'a, UserFunctionParam>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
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
    /// `f.__annotations__` — dict mapping annotated parameter names (and
    /// `'return'` for the return annotation) to their evaluated annotation
    /// values.  Populated at function-definition time (matching CPython's
    /// runtime evaluation semantics).  User code may replace the entire dict
    /// via `f.__annotations__ = {...}`.
    ///
    /// Stored as a `Value` (always `Value::dict(...)`) so that repeated
    /// attribute reads return the *same* dict object (Rc identity), matching
    /// CPython: `f.__annotations__ is f.__annotations__` is `True`.
    pub annotations: RefCell<Value>,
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

    /// High bit of [`Self::trampoline_arity`] marking a positional `*args`-only
    /// trampoline-eligible callee (#4144): `nfixed` fixed positional parameters
    /// (`0..TRAMPOLINE_ARITY_MASK`) followed by `*args` as the last parameter
    /// (no `**kwargs`, no keyword-only parameters, no own cells, no exception
    /// handlers, non-generator, non-coroutine). Plain exact-arity calls still
    /// match `nsupplied == trampoline_arity` in a single integer compare because
    /// call-site `argc <= 256 < TRAMPOLINE_VARARGS_FLAG`.
    pub const TRAMPOLINE_VARARGS_FLAG: u16 = 0x8000;

    /// Mask extracting `nfixed` from a [`Self::TRAMPOLINE_VARARGS_FLAG`]-tagged
    /// [`Self::trampoline_arity`] value (#4144).
    pub const TRAMPOLINE_ARITY_MASK: u16 = 0x7FFF;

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
    /// Lazily materialised (#2256): a function with no annotations stores the
    /// `Value::unset()` sentinel rather than an eagerly-allocated empty dict, so
    /// the (very common) unannotated function/closure does not each carry a heap
    /// dict.  On first access the empty dict is created and stored, so repeated
    /// reads return the same object — matching CPython's
    /// `f.__annotations__ is f.__annotations__` identity.  `unset()` is never a
    /// user-visible value, so it is unambiguous as the "not yet created" marker.
    pub fn annotations_value(&self) -> Value {
        {
            let cur = self.annotations.borrow();
            if !cur.is_unset() {
                return cur.clone();
            }
        }
        let dict = Value::dict(PyDict::default());
        *self.annotations.borrow_mut() = dict.clone();
        dict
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
            .filter_map(|i| self.params[i].default.clone())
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
        for p in &self.params {
            if p.is_keyword_only
                && let Some(def) = &p.default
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
    /// With no override this is just `params[pi].default` (one borrow + null
    /// check — the common case stays off the allocation path).  With an override
    /// tuple of length `n`, CPython aligns it to the *last n* positional params,
    /// so `params[pi]` receives a default only when its position among the
    /// positional params falls inside that trailing window.  An override of
    /// `None` removes all positional defaults.
    pub fn positional_default(&self, pi: usize) -> Option<Value> {
        let ov = self.defaults_override_slot();
        if ov.is_unset() {
            return self.params.get(pi).and_then(|p| p.default.clone());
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
            return param.default.clone();
        }
        ov.as_dict()
            .and_then(|d| d.get(&StrKey(&param.name)).cloned())
    }
}
