// Cached construction planning belongs to class invocation, not VM execution.

/// Resolved per-class construction facts that `instantiate_normal_instance`
/// re-derives on *every* `Cls(...)` call: the MRO-resolved `__new__` and
/// `__init__` values, plus which primitive built-in (if any) supplies the
/// storage layout.  All three are read by walking the same base chain, so a
/// single traversal yields them together.
struct ConstructionPlan {
    /// The `__new__` resolved via the MRO (identical to
    /// `lookup_class_attr(class, "__new__")`), or `None` if none found.
    new_val: Option<Value>,
    /// The `__init__` resolved via the MRO (identical to
    /// `lookup_class_attr(class, "__init__")`), or `None`.
    init_val: Option<Value>,
    /// Primitive storage-layout base classification.
    prim: PrimitiveLayout,
}

/// Resolve `__new__`, `__init__`, and the primitive-base classification for
/// `class` in a *single* linear base-chain walk.  Returns `None` (so the caller
/// falls back to the byte-identical per-attr `lookup_class_attr` path) whenever
/// any node in the chain participates in *multiple* inheritance — attribute
/// resolution there must follow the C3 MRO, which a plain depth-first chain walk
/// does not reproduce.  For the single-inheritance case (the common path, and
/// the one whose per-construction cost scales with MRO depth) this folds the
/// three separate `lookup_class_attr` / primitive-layout traversals
/// into one.
///
/// The walk mirrors `lookup_class_attr` exactly: a name resolves to the first
/// class in the chain whose *own* `attrs` defines it, and a chain that
/// terminates without an explicit base falls through to the `object` singleton
/// (the same `!has_explicit_base && !is_primitive_class` fallback).
#[inline]
fn resolve_construction_plan(class: &Rc<RefCell<PyClass>>) -> Option<ConstructionPlan> {
    let skip_iobase_del = pyrust_core::is_exact_memory_stream_without_finalizer(class);
    let mut new_val: Option<Value> = None;
    let mut init_val: Option<Value> = None;
    let mut prim = PrimitiveLayout::None;
    let mut cur = Rc::clone(class);
    loop {
        let is_prim = is_primitive_class(&cur);
        let current_layout = primitive_layout_for_class(&cur);
        let borrowed = cur.borrow();
        // Multiple inheritance anywhere in the chain → bail to the C3 slow path.
        if !borrowed.extra_bases.is_empty() {
            return None;
        }
        // A class with a finalizer is never cached either: its constructions
        // are counted on the uncached path (issue #3341), which keeps that
        // bookkeeping entirely off the cached fast path. Exact `_io.BytesIO` /
        // `_io.StringIO` skip the inherited no-op `IOBase.__del__` (#4130).
        if borrowed.attrs.contains_key("__del__") && !skip_iobase_del {
            return None;
        }
        if new_val.is_none() {
            new_val = borrowed.attrs.get("__new__").cloned();
        }
        if init_val.is_none() {
            init_val = borrowed.attrs.get("__init__").cloned();
        }
        if prim == PrimitiveLayout::None && current_layout != PrimitiveLayout::None {
            prim = current_layout;
        }
        let has_explicit_base = borrowed.base.is_some();
        let next = borrowed.base.clone();
        drop(borrowed);
        match next {
            Some(b) => cur = b,
            None => {
                // Chain terminated.  Mirror `lookup_class_attr`'s implicit
                // `object` fallback: a class with no explicit base (and that is
                // not itself a primitive singleton) inherits `object`'s attrs.
                if !has_explicit_base && !is_prim {
                    let obj = object_class_singleton();
                    if !Rc::ptr_eq(&cur, &obj) {
                        let ob = obj.borrow();
                        if new_val.is_none() {
                            new_val = ob.attrs.get("__new__").cloned();
                        }
                        if init_val.is_none() {
                            init_val = ob.attrs.get("__init__").cloned();
                        }
                    }
                }
                break;
            }
        }
    }
    Some(ConstructionPlan {
        new_val,
        init_val,
        prim,
    })
}

/// Resolve the construction plan for `class`, reusing the per-class cache when it
/// is still valid (issue #2330).  The cache is validated exactly like the
/// attribute inline caches: a hit requires both the class's own
/// `mutation_version` and the global `class_epoch()` to match the values stamped
/// when the plan was last resolved.  Either changing (a direct monkeypatch of
/// this class, or *any* class mutation that bumps the global epoch — e.g. a base
/// class being patched) forces a fresh `resolve_construction_plan` walk.
///
/// Multiply-inherited classes (`resolve_construction_plan` → `None`) are never
/// cached; the caller keeps the byte-identical per-attr C3 fallback for them.
#[inline]
fn resolve_construction_plan_cached(class: &Rc<RefCell<PyClass>>) -> Option<ConstructionPlan> {
    let cache_stamp = pyrust_core::class_cache_stamp(class.borrow().mutation_version.get());
    // Fast path: a still-valid cached plan reproduces the resolved values with
    // no base-chain walk (cheap `Value` clones + a Copy `PrimitiveLayout`).
    if let Some((class_version, epoch)) = cache_stamp
        && let Some(cached) = class.borrow().construction_cache.borrow().as_deref()
        && cached.class_version == class_version
        && cached.epoch == epoch
    {
        return Some(ConstructionPlan {
            new_val: cached.new_val.clone(),
            init_val: cached.init_val.clone(),
            prim: PrimitiveLayout::from_primitive_kind(cached.primitive_tag),
        });
    }
    // Miss (or stale): re-resolve and refresh the cache.  Only single-inheritance
    // classes (the ones `resolve_construction_plan` resolves) are cacheable.
    let plan = resolve_construction_plan(class)?;
    if let Some((class_version, epoch)) = cache_stamp {
        *class.borrow().construction_cache.borrow_mut() =
            Some(Box::new(pyrust_core::CachedConstructionPlan {
                new_val: plan.new_val.clone(),
                init_val: plan.init_val.clone(),
                primitive_tag: plan.prim.primitive_kind(),
                class_version,
                epoch,
            }));
    } else {
        // A saturated version can never become cacheable again. Drop any entry
        // filled before saturation so it cannot retain constructor Values.
        class.borrow().construction_cache.borrow_mut().take();
    }
    Some(plan)
}

/// Validated construction plan for a *plain* class, cached at one
/// `Insn::Call` site (issue #3383).
///
/// `Cls(...)` normally re-derives, on every call, that the class is not a
/// typing marker or interpreter-owned adapter class, that its metaclass does
/// not override `__call__`, that it is neither abstract nor an exception, and
/// how `__new__` / `__init__` resolve.  A plan records that all of those
/// answers were the default ones:
///
/// - no metaclass `__call__` override (#1956 / #2939 / #2944 / #2947),
/// - no non-empty `__abstractmethods__` (#3293),
/// - not a `type` subclass, no primitive storage base,
/// - for an ordinary class: `__new__` resolves to `object.__new__` and its
///   slot was never wrapped (#1143 / #2335), and `__init__` resolves to
///   `object.__init__`, to an ordinary Python function, or to a native
///   function with a [`NativeInitPlan`] (#3566, #4082),
/// - for a class with a native `__new__` ([`PlainClassShape::NativeNew`],
///   issue #4059): that `__new__` is a registered built-in other than
///   `object.__new__`, its slot was never wrapped, `__init__` resolves to
///   `object.__init__` (or nothing), and no class in the MRO defines
///   `__del__`,
/// - for an exception class (issues #3426, #3918): it carries only
///   `BaseException`'s own state ([`PlainClassShape::BaseLayoutException`]) or
///   `StopIteration`'s `args` + `value` layout
///   ([`PlainClassShape::StopIterationLayout`]), and neither it nor an
///   ancestor defines `__new__`, `__init__` or `__del__`.
///
/// Every one of those facts is a function of class attributes along the class
/// and metaclass MROs, and every class-attribute write or delete bumps both
/// the mutated class's `mutation_version` and the global `class_epoch()`.  The
/// plan is therefore valid exactly while its `(class version, epoch)` stamp
/// still matches — the same contract as the per-class construction cache and
/// the attribute inline caches.
///
/// The class and the `__init__` function are held weakly so a call site never
/// extends the lifetime of either: a current stamp proves the function is
/// still stored on a class in the (live) callee's MRO.
#[derive(Debug)]
pub(crate) struct PlainClassPlan {
    /// Weak allocation identity of the planned class (no ABA, no ownership).
    class: std::rc::Weak<RefCell<PyClass>>,
    /// `(PyClass::mutation_version, class_epoch())` the facts were read under.
    /// A `Cell` so a re-resolution that reaches the same facts (an unrelated
    /// class was mutated) refreshes the stamp without reallocating the plan.
    stamp: std::cell::Cell<(u64, u64)>,
    /// Some class in the MRO defines `__del__`, so each construction is
    /// offered to the finalizer bookkeeping (#3341 / #3353).
    has_finalizer: bool,
    /// 1-based slot index into [`NATIVE_NEW_KW_FAST_SLOTS`] for a registered
    /// keyword [`NativeNewKwFastFn`] (`0` = none, #4167). Sits inside the
    /// existing 7-byte padding after `has_finalizer` so `PlainClassPlan` stays
    /// within a single 64-byte cache line and `PlainClassShape::NativeNew`
    /// keeps its exact layout.
    native_new_kw_idx: u8,
    /// What a construction allocates and which constructor body (if any) runs.
    shape: PlainClassShape,
}

const _: () = assert!(std::mem::size_of::<PlainClassPlan>() <= 64);

/// The allocation and constructor body a [`PlainClassPlan`] performs.
///
/// Folding the mutually exclusive shape and `__init__` payload into one enum
/// keeps [`PlainClassPlan`] within a single 64-byte cache line, makes
/// [`PlainClassPlan::is_allocation_only`] a single discriminant check, and
/// lets `construct_plain_class` dispatch in one `match`.
///
/// Not `PartialEq`: [`PlainClassShape::NativeNew`] carries a function
/// pointer, whose address is not a reliable identity; compare with
/// [`PlainClassShape::same_facts`].
#[derive(Debug)]
enum PlainClassShape {
    /// Bare allocation only: `__new__` is `object.__new__` and `__init__` is
    /// `object.__init__` (any argument is an error).
    AllocationOnly,
    /// A built-in exception class, or a subclass that adds neither a
    /// constructor nor a finalizer, whose instances carry only
    /// `BaseException`'s own state: the positional arguments become `args`
    /// and nothing else runs (issue #3426).  Such a plan never has an
    /// `__init__` or a finalizer.
    BaseLayoutException,
    /// `StopIteration`, or a subclass that adds neither a constructor, a
    /// finalizer, nor another built-in exception family's state: the
    /// positional arguments become `args` and `value` is `args[0]` (or
    /// `None` when empty) (issue #3918).  Such a plan never has an
    /// `__init__` or a finalizer.
    StopIterationLayout,
    /// An ordinary instance allocation followed by an ordinary Python
    /// `__init__` function.
    PythonInit {
        function: std::rc::Weak<UserFunction>,
        /// Parameter count (including `self`) when every parameter is a plain
        /// positional-or-keyword one, so an all-positional call binds each
        /// argument (and any trailing default) straight into its register.
        /// `u32::MAX` when the signature has `*args`, `**kwargs`, or
        /// keyword-only parameters (or does not fit in `u32`) and always
        /// needs the general binder.
        positional_parameter_count: u32,
    },
    /// An ordinary instance allocation followed by a native `__init__` run
    /// through a [`NativeInitPlan`]: its owner's (e.g. `@dataclass`, issue
    /// #3566) or the generic registry one ([`RegistryNativeInit`], issue
    /// #4082).
    NativeInit {
        function: std::rc::Weak<UserFunction>,
        native: Rc<dyn NativeInitPlan>,
    },
    /// A registered native `__init__` (`io.BytesIO`, `io.StringIO`,
    /// `collections.deque`) with a direct register-window positional fast path
    /// ([`NativeInitFastFn`], #4153) that allocates from `POOL_INSTANCE_AUX`
    /// and skips `ExpandedCallArg` staging on common positional shapes, falling
    /// back to `dispatch` for complex/keyword arguments or active hooks.
    NativeInitFast {
        function: std::rc::Weak<UserFunction>,
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        fast: NativeInitFastFn,
    },
    /// A class whose `__new__` resolves to a registered native built-in
    /// (`datetime.date.__new__`, ...) and whose `__init__` resolves to
    /// `object.__init__` (or to nothing): construction is that `__new__`'s
    /// registry `dispatch` called with the class prepended, or its optional
    /// register-window [`NativeNewFastFn`] (#4153), exactly as
    /// `instantiate_normal_instance` calls it (issue #4059).  For a result
    /// that is an instance of exactly the planned class the generic
    /// `object.__init__` call is lenient and has no effect, so it is
    /// skipped; every other result takes the generic post-`__new__` tail.
    /// Such a plan never has an `__init__` or a finalizer.
    NativeNew {
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        fast: Option<NativeNewFastFn>,
    },
}

impl PlainClassShape {
    /// Do `self` and `other` construct the same way?  A native `__new__`
    /// matches only the very same dispatch function: an address that merely
    /// compares unequal for the same function costs one plan reallocation,
    /// and one that compares equal is the same code.
    #[inline]
    fn same_facts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::AllocationOnly, Self::AllocationOnly)
            | (Self::BaseLayoutException, Self::BaseLayoutException)
            | (Self::StopIterationLayout, Self::StopIterationLayout) => true,
            (
                Self::PythonInit {
                    function: current, ..
                },
                Self::PythonInit { function: new, .. },
            )
            | (
                Self::NativeInit {
                    function: current, ..
                },
                Self::NativeInit { function: new, .. },
            ) => current.ptr_eq(new),
            (
                Self::NativeInitFast {
                    function: current,
                    dispatch: cur_dispatch,
                    fast: cur_fast,
                },
                Self::NativeInitFast {
                    function: new,
                    dispatch: new_dispatch,
                    fast: new_fast,
                },
            ) => {
                current.ptr_eq(new)
                    && std::ptr::fn_addr_eq(*cur_dispatch, *new_dispatch)
                    && std::ptr::fn_addr_eq(*cur_fast, *new_fast)
            }
            (
                Self::NativeNew {
                    dispatch: current,
                    fast: cur_fast,
                },
                Self::NativeNew {
                    dispatch: new,
                    fast: new_fast,
                },
            ) => {
                std::ptr::fn_addr_eq(*current, *new)
                    && match (cur_fast, new_fast) {
                        (None, None) => true,
                        (Some(a), Some(b)) => std::ptr::fn_addr_eq(*a, *b),
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}

/// Register-window fast path for a native `__new__` constructor
/// (`datetime.date`, `datetime.datetime`, `datetime.timedelta`, #4153).
///
/// Invoked straight from `call_positional_cached`'s register window when
/// `VM_HOOK_PROFILE | VM_HOOK_MONITOR == 0`. Returns `Ok(Some(val))` on
/// direct construction (zero Python callbacks), `Ok(None)` to fall back to the
/// generic path with zero observable side effects, or `Err(err)` for canonical
/// construction errors.
pub(crate) type NativeNewFastFn =
    fn(&mut Interpreter, &Rc<RefCell<PyClass>>, &[Value]) -> Result<Option<Value>>;

/// Register-window keyword fast path for a native `__new__` constructor
/// (`datetime.timedelta(days=..., seconds=...)`, #4167).
///
/// Invoked straight from `vm_exec_call_kw` / `vm_exec_call_method_kw` on the
/// caller's register window (`args = [pos..., kw_vals...]`) and the constant
/// keyword-name tuple slice `kwnames` when `VM_HOOK_FRAME_EVENTS == 0`.
/// Returns `Ok(Some(val))` on direct construction, `Ok(None)` to fall back to
/// the generic path with zero observable side effects, or `Err(err)` for
/// canonical construction errors.
pub(crate) type NativeNewKwFastFn =
    fn(&mut Interpreter, &Rc<RefCell<PyClass>>, &[Value], &[Value]) -> Result<Option<Value>>;

/// Register-window fast path for a native `__init__` constructor
/// (`io.BytesIO`, `io.StringIO`, `collections.deque`, #4153).
///
/// Invoked straight from `call_positional_cached`'s register window when
/// `VM_HOOK_PROFILE | VM_HOOK_MONITOR == 0`. Must validate arguments before
/// allocating (`allocate_plain_aux_instance`) so returning `Ok(None)` leaves
/// zero observable side effects.
pub(crate) type NativeInitFastFn =
    fn(&mut Interpreter, &Rc<RefCell<PyClass>>, &PlainClassPlan, &[Value]) -> Result<Option<Value>>;

/// Process-wide table of register-window fast paths for native `__new__`
/// constructors. Read only while a construction plan is (re)resolved.
static NATIVE_NEW_FAST_FNS: std::sync::RwLock<Vec<(&'static str, NativeNewFastFn)>> =
    std::sync::RwLock::new(Vec::new());

const MAX_NATIVE_NEW_KW_FAST_SLOTS: usize = 16;

/// Lock-free function-pointer slots for [`NativeNewKwFastFn`] indexed by
/// `PlainClassPlan::native_new_kw_idx - 1` (#4167).
static NATIVE_NEW_KW_FAST_SLOTS: [std::sync::atomic::AtomicUsize; MAX_NATIVE_NEW_KW_FAST_SLOTS] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; MAX_NATIVE_NEW_KW_FAST_SLOTS];

/// Name-to-1-based-slot table for [`NativeNewKwFastFn`]. Read only while a
/// construction plan is (re)resolved.
static NATIVE_NEW_KW_FAST_FNS: std::sync::RwLock<Vec<(&'static str, u8)>> =
    std::sync::RwLock::new(Vec::new());

/// Process-wide table of register-window fast paths for native `__init__`
/// constructors. Read only while a construction plan is (re)resolved.
static NATIVE_INIT_FAST_FNS: std::sync::RwLock<Vec<(&'static str, NativeInitFastFn)>> =
    std::sync::RwLock::new(Vec::new());

/// Install a register-window fast path for the native `__new__` registered as
/// `registry_name` (idempotent: the first install wins, #4153).
pub(crate) fn install_native_new_fast(registry_name: &'static str, fast: NativeNewFastFn) {
    let Ok(mut table) = NATIVE_NEW_FAST_FNS.write() else {
        return;
    };
    if !table.iter().any(|(name, _)| *name == registry_name) {
        table.push((registry_name, fast));
    }
}

/// Install a register-window keyword fast path for the native `__new__`
/// registered as `registry_name` (idempotent: the first install wins, #4167).
pub(crate) fn install_native_new_kw_fast(registry_name: &'static str, fast: NativeNewKwFastFn) {
    let Ok(mut table) = NATIVE_NEW_KW_FAST_FNS.write() else {
        return;
    };
    if table.iter().any(|(name, _)| *name == registry_name) {
        return;
    }
    let slot = table.len();
    if slot >= MAX_NATIVE_NEW_KW_FAST_SLOTS {
        return;
    }
    NATIVE_NEW_KW_FAST_SLOTS[slot].store(fast as usize, std::sync::atomic::Ordering::Release);
    table.push((registry_name, (slot + 1) as u8));
}

/// Install a register-window fast path for the native `__init__` registered as
/// `registry_name` (idempotent: the first install wins, #4153).
pub(crate) fn install_native_init_fast(registry_name: &'static str, fast: NativeInitFastFn) {
    let Ok(mut table) = NATIVE_INIT_FAST_FNS.write() else {
        return;
    };
    if !table.iter().any(|(name, _)| *name == registry_name) {
        table.push((registry_name, fast));
    }
}

fn lookup_native_new_fast(registry_name: &str) -> Option<NativeNewFastFn> {
    NATIVE_NEW_FAST_FNS
        .read()
        .ok()?
        .iter()
        .find(|(name, _)| *name == registry_name)
        .map(|(_, fast)| *fast)
}

fn lookup_native_new_kw_fast_idx(registry_name: &str) -> u8 {
    NATIVE_NEW_KW_FAST_FNS
        .read()
        .ok()
        .and_then(|table| {
            table
                .iter()
                .find(|(name, _)| *name == registry_name)
                .map(|(_, idx)| *idx)
        })
        .unwrap_or(0)
}

fn lookup_native_init_fast(registry_name: &str) -> Option<NativeInitFastFn> {
    if let Some(fast) = super::builtin_methods::builtin_native_init_fast(registry_name) {
        return Some(fast);
    }
    NATIVE_INIT_FAST_FNS
        .read()
        .ok()?
        .iter()
        .find(|(name, _)| *name == registry_name)
        .map(|(_, fast)| *fast)
}

/// A native `__init__` that a [`PlainClassPlan`] runs directly on the
/// instance it just allocated (issue #3566).
///
/// The runtime owns only this typed contract.  The module that creates the
/// native function installs a [`NativeInitPlanner`] for its registry name;
/// `run` must do exactly what calling that function with `instance`
/// prepended to `args` does, including every argument diagnostic, and
/// return `None` as the function's result.  A plan holds no strong reference
/// to the class or the function.
pub(crate) trait NativeInitPlan: std::fmt::Debug {
    fn run(
        &self,
        interp: &mut Interpreter,
        function: &Rc<UserFunction>,
        instance: &Value,
        args: &[ExpandedCallArg],
    ) -> Result<()>;

    /// Whether [`Self::run_positional`] can run directly from a caller's
    /// positional register window without pushing `call_site_lines` (#4225):
    /// returns `true` only when `run_positional` is guaranteed to bind all
    /// `argc` positional arguments without invoking any Python callback
    /// (`default_factory`, `__post_init__`, custom `__setattr__`, or a binder
    /// `TypeError`).
    fn can_run_positional_callback_free(
        &self,
        _class: &Rc<RefCell<PyClass>>,
        _argc: usize,
    ) -> bool {
        false
    }

    /// Fast positional-only variant of [`Self::run`] taking `&[Value]`
    /// directly from the caller's register window with zero
    /// [`ExpandedCallArg`] staging (#4225).
    ///
    /// Returns `Ok(Some(()))` when handled, `Ok(None)` without observable side
    /// effects when hooks or argument shape (arity mismatch, required
    /// keyword-only parameters) require [`Self::run`], or `Err(err)` when the
    /// constructor body itself raises.
    fn run_positional(
        &self,
        _interp: &mut Interpreter,
        _function: &Rc<UserFunction>,
        _instance: &Value,
        _args: &[Value],
    ) -> Result<Option<()>> {
        Ok(None)
    }

    /// [`Self::run`] for a keyword construction `Cls(*positional, **kw)`
    /// (issue #3592), with the keyword names `kwnames` (Python `str`s, in
    /// call order) and their values `kwvalues` still apart, so a plan can
    /// bind them by name without building named [`ExpandedCallArg`]s.
    ///
    /// The default builds them and defers to [`Self::run`].
    fn run_keywords(
        &self,
        interp: &mut Interpreter,
        function: &Rc<UserFunction>,
        instance: &Value,
        positional: &[Value],
        kwnames: &[Value],
        kwvalues: &[Value],
    ) -> Result<()> {
        let args = expanded_keyword_args(positional, kwnames, kwvalues);
        self.run(interp, function, instance, &args)
    }
}

/// `positional` followed by each `kwnames[i] = kwvalues[i]`, as the general
/// binder's argument list.
pub(crate) fn expanded_keyword_args(
    positional: &[Value],
    kwnames: &[Value],
    kwvalues: &[Value],
) -> Vec<ExpandedCallArg> {
    debug_assert_eq!(kwnames.len(), kwvalues.len());
    let mut args = Vec::with_capacity(positional.len() + kwvalues.len());
    args.extend(positional.iter().map(|value| ExpandedCallArg {
        name: None,
        value: value.clone(),
    }));
    args.extend(
        kwnames
            .iter()
            .zip(kwvalues)
            .map(|(name, value)| ExpandedCallArg {
                name: Some(name.as_str().unwrap_or_default().to_string()),
                value: value.clone(),
            }),
    );
    args
}

/// Plans the native `__init__` `function` (a function registered under the
/// planner's registry name), or `None` to keep it on the generic call path.
pub(crate) type NativeInitPlanner = fn(&Rc<UserFunction>) -> Option<Rc<dyn NativeInitPlan>>;

/// Process-wide because each planner is a plain function pointer with no
/// state.  Read only while a construction plan is (re)resolved.
static NATIVE_INIT_PLANNERS: std::sync::RwLock<Vec<(&'static str, NativeInitPlanner)>> =
    std::sync::RwLock::new(Vec::new());

/// Install the planner for native `__init__` functions registered as
/// `registry_name` (idempotent: the first install wins).
pub(crate) fn install_native_init_planner(registry_name: &'static str, planner: NativeInitPlanner) {
    let Ok(mut planners) = NATIVE_INIT_PLANNERS.write() else {
        return;
    };
    if !planners.iter().any(|(name, _)| *name == registry_name) {
        planners.push((registry_name, planner));
    }
}

/// The generic [`NativeInitPlan`] of a registered native `__init__` that no
/// owner planner covers (`io.BytesIO`, `io.StringIO`, ..., issue #4082).
///
/// Resolved only for a `MethodDescriptor` that `invoke_class_method` would
/// call as `dispatch([instance, *args])` with no routing of its own
/// ([`crate::interpreter::DirectNativeMethod::resolve_init_registration`]),
/// so running that `dispatch` on the freshly allocated instance is the
/// generic `instantiate_normal_instance` `__init__` step minus the per-call
/// registry lookup.  The registry entry is keyed by the function's immutable
/// name, so the plan holds no reference to the class or the function.
#[derive(Debug)]
struct RegistryNativeInit {
    dispatch: crate::builtin_registry::BuiltinDispatchFn,
}

impl RegistryNativeInit {
    fn resolve(value: &Value) -> Option<Self> {
        crate::interpreter::DirectNativeMethod::resolve_init_registration(value).map(
            |registration| Self {
                dispatch: registration.dispatch,
            },
        )
    }

    /// Call `dispatch` with `combined` (`[instance, *args]`), borrowing the
    /// shared invoke buffer exactly as `invoke_class_method` does: it is
    /// taken here, so a construction nested in `dispatch` (an argument's
    /// `__index__`, `__str__`, buffer export, ...) finds it empty and uses
    /// its own, and it is put back whether `dispatch` returned or raised.
    #[inline]
    fn dispatch_with_receiver(
        &self,
        interp: &mut Interpreter,
        fill: impl FnOnce(&mut ExpandedArgBuf),
    ) -> Result<()> {
        let mut combined = std::mem::take(&mut interp.cold.invoke_arg_buf);
        combined.clear();
        fill(&mut combined);
        let result = (self.dispatch)(interp, &combined);
        combined.clear();
        interp.cold.invoke_arg_buf = combined;
        init_result_is_none(result?)
    }

    /// The generic `__init__` step itself, for a call while a profiler or a
    /// `sys.monitoring` tool is armed: those observe the generic path.
    #[cold]
    #[inline(never)]
    fn run_generic(
        interp: &mut Interpreter,
        function: &Rc<UserFunction>,
        instance: &Value,
        args: &[ExpandedCallArg],
    ) -> Result<()> {
        let method = Value::user_function(Rc::clone(function));
        init_result_is_none(invoke_class_method(interp, method, instance.clone(), args)?)
    }
}

impl NativeInitPlan for RegistryNativeInit {
    fn run(
        &self,
        interp: &mut Interpreter,
        function: &Rc<UserFunction>,
        instance: &Value,
        args: &[ExpandedCallArg],
    ) -> Result<()> {
        if interp.vm_hooks_flags & (VM_HOOK_PROFILE | super::execution::VM_HOOK_MONITOR) != 0 {
            return Self::run_generic(interp, function, instance, args);
        }
        self.dispatch_with_receiver(interp, |combined| {
            combined.push(ExpandedCallArg {
                name: None,
                value: instance.clone(),
            });
            combined.extend(args.iter().cloned());
        })
    }

    /// [`Self::run`] with the keyword arguments named in place in the
    /// shared buffer, so a keyword construction builds no intermediate
    /// argument list.
    fn run_keywords(
        &self,
        interp: &mut Interpreter,
        function: &Rc<UserFunction>,
        instance: &Value,
        positional: &[Value],
        kwnames: &[Value],
        kwvalues: &[Value],
    ) -> Result<()> {
        if interp.vm_hooks_flags & (VM_HOOK_PROFILE | super::execution::VM_HOOK_MONITOR) != 0 {
            let args = expanded_keyword_args(positional, kwnames, kwvalues);
            return Self::run_generic(interp, function, instance, &args);
        }
        debug_assert_eq!(kwnames.len(), kwvalues.len());
        self.dispatch_with_receiver(interp, |combined| {
            combined.push(ExpandedCallArg {
                name: None,
                value: instance.clone(),
            });
            combined.extend(positional.iter().map(|value| ExpandedCallArg {
                name: None,
                value: value.clone(),
            }));
            combined.extend(
                kwnames
                    .iter()
                    .zip(kwvalues)
                    .map(|(name, value)| ExpandedCallArg {
                        name: Some(name.as_str().unwrap_or_default().to_string()),
                        value: value.clone(),
                    }),
            );
        })
    }
}

/// `type.__call__`'s check of an `__init__` result: anything but `None` is
/// the generic construction's `TypeError`, with its exact wording.
#[inline]
fn init_result_is_none(result: Value) -> Result<()> {
    if result.is_none() {
        return Ok(());
    }
    Err(init_result_not_none_error(&result))
}

#[cold]
#[inline(never)]
fn init_result_not_none_error(result: &Value) -> PyError {
    pyrust_core::type_err!(&format!(
        "__init__() should return None, not '{}'",
        pyrust_core::builtin_type_name(result),
    ))
}

/// The registry dispatch (and optional register-window fast path, #4153) of the
/// native `__new__` `value` (issue #4059): the function
/// `instantiate_normal_instance` calls for a `BuiltinFunction` `__new__`
/// (`call_builtin_new_value`).  `None` for anything else, for an unregistered
/// name (the generic path owns that error), and for `object.__new__` under any
/// identity (its argument checks belong to the generic allocation path).
fn native_new_dispatch(
    value: &Value,
) -> Option<(
    crate::builtin_registry::BuiltinDispatchFn,
    Option<NativeNewFastFn>,
    u8,
)> {
    let ValueKind::BuiltinFunction(name) = value.kind() else {
        return None;
    };
    if name == "object.__new__" {
        return None;
    }
    let dispatch = crate::builtin_registry::lookup_registration(name)?.dispatch;
    Some((
        dispatch,
        lookup_native_new_fast(name),
        lookup_native_new_kw_fast_idx(name),
    ))
}

impl PlainClassPlan {
    /// Does this plan describe exactly `class` (allocation identity)?
    #[inline]
    pub(crate) fn is_for_class(&self, class: &Rc<RefCell<PyClass>>) -> bool {
        std::ptr::eq(self.class.as_ptr(), Rc::as_ptr(class))
    }

    /// Is the stamp the facts were read under still current for `class`?
    #[inline]
    pub(crate) fn is_current(&self, class: &Rc<RefCell<PyClass>>) -> bool {
        let (class_version, epoch) = self.stamp.get();
        pyrust_core::class_cache_stamp_matches(
            class.borrow().mutation_version.get(),
            class_version,
            epoch,
        )
    }

    /// Construction is allocation only: `__init__` is `object.__init__` and
    /// no native `__new__` runs (issue #4059).
    #[inline]
    pub(crate) fn is_allocation_only(&self) -> bool {
        matches!(
            self.shape,
            PlainClassShape::AllocationOnly
                | PlainClassShape::BaseLayoutException
                | PlainClassShape::StopIterationLayout
        )
    }

    /// Whether this plan has a register-window positional fast path that skips
    /// `call_arg_buf` / `ExpandedCallArg` staging (#3383, #3918, #4153, #4225).
    #[inline]
    pub(crate) fn has_reg_window_fast_path(&self) -> bool {
        matches!(
            self.shape,
            PlainClassShape::AllocationOnly
                | PlainClassShape::BaseLayoutException
                | PlainClassShape::StopIterationLayout
                | PlainClassShape::NativeNew { fast: Some(_), .. }
                | PlainClassShape::NativeInit { .. }
                | PlainClassShape::NativeInitFast { .. }
        )
    }

    /// Whether this plan constructs an instance and runs a Python-defined
    /// `__init__` (`PlainClassShape::PythonInit`, NOT `NativeInit`, #4225).
    #[inline]
    pub(crate) fn is_python_init(&self) -> bool {
        matches!(self.shape, PlainClassShape::PythonInit { .. })
    }

    /// The plan constructs a built-in exception that carries only
    /// `BaseException`'s own state.
    #[inline]
    pub(crate) fn is_base_layout_exception(&self) -> bool {
        matches!(self.shape, PlainClassShape::BaseLayoutException)
    }

    /// The plan constructs `StopIteration` (or a plain subclass) carrying only
    /// `BaseException`'s own state plus the `value` slot (issue #3918).
    #[inline]
    #[cfg(test)]
    pub(crate) fn is_stop_iteration_layout(&self) -> bool {
        matches!(self.shape, PlainClassShape::StopIterationLayout)
    }

    /// The plan calls a native `__new__` and skips `object.__init__`
    /// (issue #4059).
    #[inline]
    #[cfg(test)]
    pub(crate) fn is_native_new(&self) -> bool {
        matches!(self.shape, PlainClassShape::NativeNew { .. })
    }

    /// The registered register-window keyword fast path for this plan's
    /// `NativeNew`, if any (lock-free slot load, #4167).
    #[inline(always)]
    pub(crate) fn native_new_kw_fast(&self) -> Option<NativeNewKwFastFn> {
        let idx = self.native_new_kw_idx;
        if idx == 0 {
            return None;
        }
        let addr =
            NATIVE_NEW_KW_FAST_SLOTS[(idx - 1) as usize].load(std::sync::atomic::Ordering::Acquire);
        if addr == 0 {
            return None;
        }
        // SAFETY: Every non-zero entry in `NATIVE_NEW_KW_FAST_SLOTS` was stored
        // by `install_native_new_kw_fast` from a valid `NativeNewKwFastFn`.
        Some(unsafe { std::mem::transmute::<usize, NativeNewKwFastFn>(addr) })
    }

    /// The plan constructs a planned exception layout (`BaseLayoutException`
    /// or `StopIterationLayout`) that packs positional arguments directly into
    /// native slots with no Python constructor or finalizer (issue #3918).
    #[inline]
    pub(crate) fn is_exception_layout(&self) -> bool {
        matches!(
            self.shape,
            PlainClassShape::BaseLayoutException | PlainClassShape::StopIterationLayout
        )
    }

    /// The ordinary-function `__init__` an all-positional construction may
    /// run on the VM call trampoline (issue #3567), or `None` when
    /// construction is allocation only, the `__init__` is native, or its
    /// signature always needs the general binder.  The trampoline gate still
    /// decides whether the function itself is eligible.
    #[inline]
    pub(crate) fn trampoline_init(&self) -> Option<Rc<UserFunction>> {
        let PlainClassShape::PythonInit {
            function,
            positional_parameter_count,
        } = &self.shape
        else {
            return None;
        };
        if *positional_parameter_count == u32::MAX {
            return None;
        }
        function.upgrade()
    }

    /// The ordinary-function `__init__` of the plan, whatever its signature
    /// (issue #3592): a keyword construction binds it through its call
    /// site's keyword plan, which decides for itself whether the signature
    /// is simple.  `None` when construction is allocation only or the
    /// `__init__` is native.
    #[inline]
    pub(crate) fn python_init(&self) -> Option<Rc<UserFunction>> {
        if !self.is_python_init() {
            return None;
        }
        let PlainClassShape::PythonInit { function, .. } = &self.shape else {
            return None;
        };
        function.upgrade()
    }

    /// The native `__init__` of the plan and its [`NativeInitPlan`]
    /// (issue #3592), or `None` when it is not native.
    #[inline]
    pub(crate) fn native_init(&self) -> Option<(Rc<dyn NativeInitPlan>, Rc<UserFunction>)> {
        match &self.shape {
            PlainClassShape::NativeInit { function, native } => {
                let func = function.upgrade()?;
                if func.code_rebound.get() {
                    return None;
                }
                Some((Rc::clone(native), func))
            }
            PlainClassShape::NativeInitFast {
                function, dispatch, ..
            } => {
                let func = function.upgrade()?;
                if func.code_rebound.get() {
                    return None;
                }
                Some((
                    Rc::new(RegistryNativeInit {
                        dispatch: *dispatch,
                    }) as Rc<dyn NativeInitPlan>,
                    func,
                ))
            }
            _ => None,
        }
    }

    /// Whether constructions are offered to the finalizer bookkeeping.
    #[cfg(test)]
    pub(crate) fn has_finalizer(&self) -> bool {
        self.has_finalizer
    }

    /// Adopt `fresh`'s stamp when it resolved to the very same construction
    /// facts, so an unrelated class mutation costs one re-resolution instead
    /// of a new plan allocation.  Returns `false` when the facts changed.
    #[inline]
    pub(crate) fn refresh_from(&self, fresh: &PlainClassPlan) -> bool {
        if self.has_finalizer != fresh.has_finalizer
            || self.native_new_kw_idx != fresh.native_new_kw_idx
            || !self.shape.same_facts(&fresh.shape)
        {
            return false;
        }
        self.stamp.set(fresh.stamp.get());
        true
    }
}

/// Is `value` an immutable built-in collection (`tuple` / `frozenset`)?
///
/// Decided by typed identity, never by a Python-visible type name.
fn is_immutable_builtin_collection(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Tuple(_) => true,
        ValueKind::BuiltinObject { ops, .. } => {
            ops.canonical_class_tag() == Some(pyrust_core::CanonicalClassTag::Frozenset)
        }
        _ => false,
    }
}

impl Interpreter {
    /// Probe (and populate on first empty miss) a `CallMethodKw` site's
    /// `attr_cache` for a module-owned `PlainClassPlan` carrying a registered
    /// [`NativeNewKwFastFn`] (#4167).
    ///
    /// Kept in `calls` (outside the `vm` opcode loop) so `vm` never references
    /// `CallBuiltinCacheEntry` directly (`ownership_tests`).
    #[inline(always)]
    pub(crate) fn probe_module_native_new_kw_plan(
        &mut self,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
        name_idx: u16,
        obj_val: &Value,
    ) -> Option<(Rc<RefCell<PyClass>>, Rc<PlainClassPlan>)> {
        use crate::bytecode::{AttrCacheEntry, ModuleCallTarget, is_attr_cache_site};
        use crate::interpreter::CallBuiltinCacheEntry;

        let pyrust_core::Opaque::PyModule(module) = obj_val.as_some().and_then(Value::as_opaque)?
        else {
            return None;
        };
        let is_empty = {
            let cache = code.attr_cache.borrow();
            match cache.get(site_pc) {
                Some(AttrCacheEntry::ModuleAttr(entry)) => {
                    let borrowed = module.borrow();
                    let mod_state = borrowed.mutation_state_ref();
                    if entry.provider.same_provider(mod_state)
                        && entry.provider.matches_cache_version(entry.version)
                        && let ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(plan)) =
                            &entry.target
                        && plan.native_new_kw_fast().is_some()
                        && let Some(callee) = entry.callee.upgrade()
                        && let ValueKind::PyClass(class) = callee.kind()
                    {
                        return Some((Rc::clone(class), Rc::clone(plan)));
                    }
                    return None;
                }
                None | Some(AttrCacheEntry::Empty) => true,
                _ => false,
            }
        };
        if !is_empty {
            return None;
        }
        // Cold first-call fill for `module.Class(k=v)` (e.g. `datetime.timedelta(days=3)`):
        // mirror `update_module_call_method_cache`'s exact eligibility guards.
        let method = code.names.get(name_idx as usize)?;
        if method.starts_with("__") && method.ends_with("__") {
            return None;
        }
        let (provider, version, callee) = {
            let borrowed = module.borrow();
            if borrowed.has_deferred_init() || borrowed.live_namespace().is_some() {
                return None;
            }
            let version = borrowed.mutation_state_ref().cache_version()?;
            let callee = borrowed
                .get_attr_value(method)
                .filter(|value| !value.is_unset())?;
            (borrowed.mutation_state(), version, callee)
        };
        let ValueKind::PyClass(class) = callee.kind() else {
            return None;
        };
        let plan = self.resolve_plain_class_plan(class)?;
        plan.native_new_kw_fast()?;
        let plan = Rc::new(plan);
        let entry = AttrCacheEntry::module_attr(
            provider,
            version,
            &callee,
            ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(Rc::clone(&plan))),
        )?;
        code.attr_cache.borrow_mut().set_or_init(
            &code.insns,
            site_pc,
            is_attr_cache_site,
            || AttrCacheEntry::Empty,
            entry,
        );
        Some((Rc::clone(class), plan))
    }

    /// Resolve the plain-class construction plan for `class`, or `None` when
    /// any step of `Cls(...)` deviates from default `type.__call__` allocation
    /// plus an ordinary-function `__init__` (or a registered native `__new__`
    /// plus `object.__init__`, issue #4059).
    ///
    /// This is the single place that decides plain-class eligibility; it
    /// mirrors, in order, the checks of `call_class_after_primitive_miss`,
    /// `call_class_expanded`, `default_construct`, and
    /// `instantiate_normal_instance`.  It runs no Python code, so the stamp it
    /// records cannot go stale while the facts are being read.
    pub(crate) fn resolve_plain_class_plan(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
    ) -> Option<PlainClassPlan> {
        // Typing markers and canonical adapter classes never reach generic
        // construction; the adapter domain owns that routing decision.
        if Self::class_has_construction_adapter(class) {
            return None;
        }
        let (stamp, abstracts) = {
            let borrowed = class.borrow();
            // Interpreter-owned classes are constructed by their own adapters.
            if borrowed.canonical_tag.is_some() || borrowed.builtin_type_tag.is_some() {
                return None;
            }
            (
                pyrust_core::class_cache_stamp(borrowed.mutation_version.get())?,
                borrowed.attrs.get("__abstractmethods__").cloned(),
            )
        };
        // Only an *immutable* empty `__abstractmethods__` is provably harmless:
        // the generic path re-reads its truthiness on every construction, so a
        // mutable (or user-defined) value could turn truthy without any class
        // mutation to invalidate the plan.
        if let Some(abstracts) = abstracts
            && (!is_immutable_builtin_collection(&abstracts)
                || self.truthy_value(&abstracts).unwrap_or(true))
        {
            return None;
        }
        // Any `__call__` on a user metaclass (function, descriptor, or anything
        // else) keeps the class on the generic dispatch path.
        if crate::interpreter::metaclass_dunder(class, "__call__").is_some() {
            return None;
        }
        let exception_kinds = classify_exception_class(class);
        if exception_kinds.exception {
            return Self::resolve_exception_plan(class, stamp, exception_kinds);
        }
        if class_is_subclass_of(class, &type_class_singleton()) {
            return None;
        }
        Self::resolve_plain_class_slots(class, stamp)
    }

    /// The exception half of [`Self::resolve_plain_class_plan`], mirroring
    /// `default_construct` and `construct_exception_instance` (issues #3426,
    /// #3918).
    ///
    /// Only a class those two would construct by packing positional arguments
    /// into `BaseException`'s native slots (or `StopIteration`'s `args` +
    /// `value` slots) is planned: any other built-in family with attributes or
    /// argument validation of its own, any `__new__` / `__init__` along the
    /// chain, and any `__del__` (whose constructions the generic path counts,
    /// #3341) stays on the generic path.
    fn resolve_exception_plan(
        class: &Rc<RefCell<PyClass>>,
        stamp: (u64, u64),
        kinds: crate::interpreter::ExcClassKinds,
    ) -> Option<PlainClassPlan> {
        if kinds.has_user_new
            || kinds.has_user_init
            || lookup_class_attr(class, "__del__").is_some()
        {
            return None;
        }
        let shape = if kinds.has_base_layout_only() {
            PlainClassShape::BaseLayoutException
        } else if crate::interpreter::is_stop_iteration_layout_only(&kinds) {
            PlainClassShape::StopIterationLayout
        } else {
            return None;
        };
        Some(PlainClassPlan {
            class: Rc::downgrade(class),
            stamp: std::cell::Cell::new(stamp),
            has_finalizer: false,
            native_new_kw_idx: 0,
            shape,
        })
    }

    /// The `__new__` / `__init__` / `__del__` half of
    /// [`Self::resolve_plain_class_plan`], mirroring
    /// `instantiate_normal_instance`.
    fn resolve_plain_class_slots(
        class: &Rc<RefCell<PyClass>>,
        stamp: (u64, u64),
    ) -> Option<PlainClassPlan> {
        let (new_val, init_val, prim, has_finalizer) = match resolve_construction_plan_cached(class)
        {
            // The per-class plan is only ever cached for a finalizer-free chain.
            Some(plan) => (plan.new_val, plan.init_val, plan.prim, false),
            None => (
                lookup_class_attr(class, "__new__"),
                lookup_class_attr(class, "__init__"),
                classify_primitive_layout(class),
                lookup_class_attr(class, "__del__").is_some(),
            ),
        };
        if prim != PrimitiveLayout::None {
            return None;
        }
        let native_new = match new_val {
            None => None,
            Some(value)
                if crate::interpreter::value_is_canonical_slot(
                    &value,
                    crate::interpreter::CanonicalSlot::ObjectNew,
                ) =>
            {
                None
            }
            // Any other `__new__` is planned only when it is a registered
            // native built-in (issue #4059), which `instantiate_normal_instance`
            // calls through that registration's dispatch.
            Some(value) => Some(native_new_dispatch(&value)?),
        };
        // A wrapped `__new__` slot changes the excess-argument diagnostics even
        // though the attribute resolves back to `object.__new__` (#2335).
        if class_chain_new_slot_wrapped(class) {
            return None;
        }
        if let Some((dispatch, fast, native_new_kw_idx)) = native_new {
            // Only `object.__init__` (or no `__init__` at all) is provably a
            // no-op after a native `__new__`; any other `__init__`, and a
            // finalizer's construction bookkeeping, stay on the generic path.
            let init_is_object = init_val.as_ref().is_none_or(|value| {
                crate::interpreter::value_is_canonical_slot(
                    value,
                    crate::interpreter::CanonicalSlot::ObjectInit,
                )
            });
            if !init_is_object || has_finalizer {
                return None;
            }
            return Some(PlainClassPlan {
                class: Rc::downgrade(class),
                stamp: std::cell::Cell::new(stamp),
                has_finalizer: false,
                native_new_kw_idx,
                shape: PlainClassShape::NativeNew { dispatch, fast },
            });
        }
        let shape = match init_val {
            None => PlainClassShape::AllocationOnly,
            Some(value)
                if crate::interpreter::value_is_canonical_slot(
                    &value,
                    crate::interpreter::CanonicalSlot::ObjectInit,
                ) =>
            {
                PlainClassShape::AllocationOnly
            }
            Some(value) => match value.kind() {
                ValueKind::UserFunction(function)
                    if function.kind == pyrust_core::UserFunctionKind::Regular =>
                {
                    let simple_signature = !function
                        .params
                        .iter()
                        .any(|param| param.is_args || param.is_kwargs || param.is_keyword_only);
                    let positional_parameter_count = if simple_signature {
                        u32::try_from(function.params.len()).unwrap_or(u32::MAX)
                    } else {
                        u32::MAX
                    };
                    PlainClassShape::PythonInit {
                        function: Rc::downgrade(function),
                        positional_parameter_count,
                    }
                }
                // A native `__init__` its owner plans (a generated
                // `@dataclass` `__init__`, issue #3566), a register-window
                // fast native `__init__` (`BytesIO`/`StringIO`/`deque`, #4153),
                // or a registered method descriptor the generic registry plan
                // calls directly (issue #4082).
                ValueKind::BuiltinFunction(name) => {
                    let function = value.as_function_rc()?;
                    let owner_planner = NATIVE_INIT_PLANNERS
                        .read()
                        .ok()?
                        .iter()
                        .find(|(registered, _)| *registered == name)
                        .map(|(_, planner)| *planner);
                    if let Some(planner) = owner_planner {
                        let native = planner(function)?;
                        PlainClassShape::NativeInit {
                            function: Rc::downgrade(function),
                            native,
                        }
                    } else {
                        let reg = RegistryNativeInit::resolve(&value)?;
                        if let Some(fast) = lookup_native_init_fast(name) {
                            PlainClassShape::NativeInitFast {
                                function: Rc::downgrade(function),
                                dispatch: reg.dispatch,
                                fast,
                            }
                        } else {
                            PlainClassShape::NativeInit {
                                function: Rc::downgrade(function),
                                native: Rc::new(reg) as Rc<dyn NativeInitPlan>,
                            }
                        }
                    }
                }
                // Descriptors, classmethod / staticmethod slots, other
                // builtins, and non-callables keep the shared
                // `invoke_class_method` dispatch.
                _ => return None,
            },
        };
        Some(PlainClassPlan {
            class: Rc::downgrade(class),
            stamp: std::cell::Cell::new(stamp),
            has_finalizer,
            native_new_kw_idx: 0,
            shape,
        })
    }
}

#[cfg(test)]
mod construction_identity_tests {
    use super::{
        Interpreter, PrimitiveLayout, PyClass, Rc, RefCell, ValueKind, object_class_singleton,
        resolve_construction_plan_cached,
    };

    #[test]
    fn renamed_primitive_base_constructs_from_typed_cached_identity() {
        let builtin = crate::interpreter::primitive_class_by_name("list").unwrap();
        let original_name =
            std::mem::replace(&mut builtin.borrow_mut().name, "renamed-list".into());
        let subclass = Rc::new(RefCell::new(PyClass::new(
            "ListChild",
            "ListChild",
            Some(Rc::clone(&builtin)),
            indexmap::IndexMap::new(),
        )));

        let plan = resolve_construction_plan_cached(&subclass).unwrap();
        let cached_tag = subclass
            .borrow()
            .construction_cache
            .borrow()
            .as_ref()
            .unwrap()
            .primitive_tag;
        let cached_plan = resolve_construction_plan_cached(&subclass).unwrap();
        let mut interp = Interpreter::default();
        let constructed = interp.call_class_expanded(Rc::clone(&subclass), &[]);

        // Restore mutable presentation metadata before asserting so a failure
        // cannot leak the renamed singleton into later tests on this thread.
        builtin.borrow_mut().name = original_name;

        assert!(matches!(
            plan.prim,
            PrimitiveLayout::Mutable(pyrust_core::CanonicalClassTag::List)
        ));
        assert_eq!(
            cached_tag,
            Some(pyrust_core::CanonicalClassTag::List),
            "construction cache must retain typed identity"
        );
        assert!(matches!(
            cached_plan.prim,
            PrimitiveLayout::Mutable(pyrust_core::CanonicalClassTag::List)
        ));

        let value = constructed.unwrap();
        let ValueKind::PyInstance(instance) = value.kind() else {
            panic!("primitive subclass construction must return an instance");
        };
        let backing = instance
            .borrow()
            .attrs
            .builtin_data()
            .cloned()
            .expect("primitive subclass must have backing storage");
        assert!(matches!(backing.kind(), ValueKind::List(items) if items.is_empty()));
    }

    #[test]
    fn same_named_user_class_has_no_primitive_construction_identity() {
        let spoof = Rc::new(RefCell::new(PyClass::new(
            "list",
            "list",
            Some(object_class_singleton()),
            indexmap::IndexMap::new(),
        )));

        let plan = resolve_construction_plan_cached(&spoof).unwrap();
        assert!(matches!(plan.prim, PrimitiveLayout::None));
        assert_eq!(
            spoof
                .borrow()
                .construction_cache
                .borrow()
                .as_ref()
                .unwrap()
                .primitive_tag,
            None
        );

        let mut interp = Interpreter::default();
        let value = interp.call_class_expanded(spoof, &[]).unwrap();
        let ValueKind::PyInstance(instance) = value.kind() else {
            panic!("user class construction must return an instance");
        };
        assert!(instance.borrow().attrs.builtin_data().is_none());
    }

    fn class_named(interp: &mut Interpreter, name: &str) -> Rc<RefCell<PyClass>> {
        let value = interp.lookup_name(name).unwrap().expect("class is defined");
        let ValueKind::PyClass(class) = value.kind() else {
            panic!("{name} is not a class");
        };
        Rc::clone(class)
    }

    #[test]
    fn native_new_plan_admits_only_object_init_finalizer_free_classes() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                "from datetime import date, datetime, time, timedelta\n\
                 class D(date): pass\n\
                 class DInit(date):\n    def __init__(self, *a): pass\n\
                 class DNew(date):\n    def __new__(cls, *a): return date(2000, 1, 1)\n\
                 class DDel(date):\n    def __del__(self): pass\n\
                 class Meta(type):\n    def __call__(cls, *a): return super().__call__(*a)\n\
                 class DMeta(date, metaclass=Meta): pass\n\
                 class DWrapped(date): pass\n\
                 DWrapped.__new__ = date.__new__\n\
                 class Plain: pass\n",
                None,
                None,
            )
            .unwrap();
        for name in ["date", "datetime", "time", "timedelta", "D"] {
            let class = class_named(&mut interp, name);
            let plan = interp
                .resolve_plain_class_plan(&class)
                .unwrap_or_else(|| panic!("{name} has no construction plan"));
            assert!(plan.is_native_new(), "{name} is not a native-new plan");
            assert!(!plan.is_allocation_only(), "{name} would skip its __new__");
            assert!(!plan.is_exception_layout());
            assert!(plan.trampoline_init().is_none());
            assert!(plan.python_init().is_none());
            assert!(plan.native_init().is_none());
            assert!(!plan.has_finalizer());
        }
        // A custom `__init__`, a Python `__new__`, a finalizer, a metaclass
        // `__call__` and a wrapped `__new__` slot all stay generic.
        for name in ["DInit", "DNew", "DDel", "DMeta", "DWrapped"] {
            let class = class_named(&mut interp, name);
            assert!(
                interp.resolve_plain_class_plan(&class).is_none(),
                "{name} must keep the generic construction path"
            );
        }
        let plain = class_named(&mut interp, "Plain");
        let plan = interp.resolve_plain_class_plan(&plain).unwrap();
        assert!(!plan.is_native_new());
        assert!(plan.is_allocation_only());
    }

    #[test]
    fn native_new_plan_refreshes_only_for_the_same_dispatch() {
        let mut interp = Interpreter::default();
        interp
            .exec_source("from datetime import date, timedelta\n", None, None)
            .unwrap();
        let date = class_named(&mut interp, "date");
        let timedelta = class_named(&mut interp, "timedelta");
        let date_plan = interp.resolve_plain_class_plan(&date).unwrap();
        let date_again = interp.resolve_plain_class_plan(&date).unwrap();
        let delta_plan = interp.resolve_plain_class_plan(&timedelta).unwrap();
        assert!(date_plan.refresh_from(&date_again));
        assert!(!date_plan.refresh_from(&delta_plan));
    }

    #[test]
    fn registry_native_init_plan_admits_only_invoke_equivalent_descriptors() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                "import io, collections\n\
                 BytesIO = io.BytesIO\n\
                 StringIO = io.StringIO\n\
                 class B(io.BytesIO): pass\n\
                 class S(io.StringIO): pass\n\
                 class Leaf(B): pass\n\
                 class Tell(io.BytesIO):\n    __init__ = io.BytesIO.tell\n\
                 class BDel(io.BytesIO):\n    def __del__(self): pass\n\
                 class PyInit(io.BytesIO):\n    def __init__(self, *a): pass\n\
                 class BNew(io.BytesIO):\n    def __new__(cls, *a): return object.__new__(cls)\n\
                 class Meta(type(io.BytesIO)):\n    def __call__(cls, *a): return super().__call__(*a)\n\
                 class BMeta(io.BytesIO, metaclass=Meta): pass\n\
                 class Static:\n    __init__ = staticmethod(print)\n\
                 class Len:\n    __init__ = len\n",
                None,
                None,
            )
            .unwrap();
        for name in ["BytesIO", "StringIO", "B", "S", "Leaf", "Tell", "BDel"] {
            let class = class_named(&mut interp, name);
            let plan = interp
                .resolve_plain_class_plan(&class)
                .unwrap_or_else(|| panic!("{name} has no construction plan"));
            assert!(
                plan.native_init().is_some(),
                "{name} is not a native-init plan"
            );
            assert!(!plan.is_allocation_only(), "{name} would skip its __init__");
            assert!(!plan.is_native_new());
            assert!(plan.python_init().is_none());
            assert!(plan.trampoline_init().is_none());
        }
        let bdel = class_named(&mut interp, "BDel");
        assert!(
            interp
                .resolve_plain_class_plan(&bdel)
                .unwrap()
                .has_finalizer()
        );
        // Exact `_io.BytesIO` / `_io.StringIO` skip `IOBase.__del__` on drop (#4130),
        // while their subclasses (`B`, `S`, `Leaf`) still keep `has_finalizer = true`.
        for name in ["BytesIO", "StringIO"] {
            let class = class_named(&mut interp, name);
            assert!(
                !interp
                    .resolve_plain_class_plan(&class)
                    .unwrap()
                    .has_finalizer(),
                "{name} must not arm finalizer bookkeeping on exact instances"
            );
        }
        for name in ["B", "S", "Leaf"] {
            let class = class_named(&mut interp, name);
            assert!(
                interp
                    .resolve_plain_class_plan(&class)
                    .unwrap()
                    .has_finalizer(),
                "{name} subclass must still inherit IOBase.__del__ finalization"
            );
        }
        let pyinit = class_named(&mut interp, "PyInit");
        let plan = interp.resolve_plain_class_plan(&pyinit).unwrap();
        assert!(plan.python_init().is_some() && plan.native_init().is_none());
        // A Python `__new__`, a metaclass `__call__`, a `staticmethod`
        // wrapper and a module function in `__init__` all stay generic.
        for name in ["BNew", "BMeta", "Static", "Len"] {
            let class = class_named(&mut interp, name);
            assert!(
                interp.resolve_plain_class_plan(&class).is_none(),
                "{name} must keep the generic construction path"
            );
        }
        // The same native `__init__` refreshes a stale plan in place.
        let b = class_named(&mut interp, "B");
        let first = interp.resolve_plain_class_plan(&b).unwrap();
        let again = interp.resolve_plain_class_plan(&b).unwrap();
        let tell = class_named(&mut interp, "Tell");
        let tell = interp.resolve_plain_class_plan(&tell).unwrap();
        assert!(first.refresh_from(&again));
        assert!(!first.refresh_from(&tell));
    }

    fn registry_init_raising(
        interp: &mut Interpreter,
        args: &[super::ExpandedCallArg],
    ) -> super::Result<super::Value> {
        // The caller's buffer is taken while the native `__init__` runs.
        assert!(interp.cold.invoke_arg_buf.capacity() < 64);
        assert_eq!(args.len(), 3);
        assert_eq!(args[2].name.as_deref(), Some("kw"));
        Err(pyrust_core::type_err!("boom"))
    }

    fn registry_init_returning(
        interp: &mut Interpreter,
        args: &[super::ExpandedCallArg],
    ) -> super::Result<super::Value> {
        assert!(interp.cold.invoke_arg_buf.capacity() < 64);
        // A nested construction finds the buffer empty and puts back its own.
        interp.cold.invoke_arg_buf.push(args[0].clone());
        interp.cold.invoke_arg_buf.clear();
        Ok(super::Value::int(args.len() as i64))
    }

    #[test]
    fn registry_native_init_restores_the_shared_buffer_on_every_exit() {
        use super::NativeInitPlan;
        let mut interp = Interpreter::default();
        let function = super::Value::builtin_function("io.BytesIO.__init__");
        let function = Rc::clone(function.as_function_rc().unwrap());
        let instance = super::Value::int(7);
        let marked_buffer = |interp: &mut Interpreter| {
            interp.cold.invoke_arg_buf = super::ExpandedArgBuf::with_capacity(64);
        };

        marked_buffer(&mut interp);
        let raising = super::RegistryNativeInit {
            dispatch: registry_init_raising,
        };
        let err = raising
            .run_keywords(
                &mut interp,
                &function,
                &instance,
                &[super::Value::int(1)],
                &[super::Value::string("kw")],
                &[super::Value::int(2)],
            )
            .unwrap_err();
        assert!(err.to_string().contains("boom"), "{err}");
        assert!(interp.cold.invoke_arg_buf.capacity() >= 64);
        assert!(interp.cold.invoke_arg_buf.is_empty());

        marked_buffer(&mut interp);
        let returning = super::RegistryNativeInit {
            dispatch: registry_init_returning,
        };
        let err = returning
            .run(&mut interp, &function, &instance, &[])
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("__init__() should return None, not 'int'"),
            "{err}"
        );
        assert!(interp.cold.invoke_arg_buf.capacity() >= 64);
        assert!(interp.cold.invoke_arg_buf.is_empty());
    }

    #[test]
    fn plain_class_plan_stays_compact() {
        // Folding `init` and `shape` into a single enum keeps `PlainClassPlan`
        // within a single 64-byte cache line.
        assert!(std::mem::size_of::<super::PlainClassShape>() <= 32);
        assert!(std::mem::size_of::<super::PlainClassPlan>() <= 64);
    }

    #[test]
    fn saturated_class_version_disables_construction_cache_fill() {
        let class = Rc::new(RefCell::new(PyClass::new(
            "Saturated",
            "Saturated",
            Some(object_class_singleton()),
            indexmap::IndexMap::new(),
        )));
        class.borrow().mutation_version.set(u64::MAX);

        let plan = resolve_construction_plan_cached(&class);

        assert!(plan.is_some());
        assert!(
            class.borrow().construction_cache.borrow().is_none(),
            "a saturated class version must never populate an equality cache"
        );
    }

    #[test]
    fn is_python_init_distinguishes_python_init_from_native_and_dataclass() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                "import io\n\
                 from datetime import date\n\
                 from dataclasses import dataclass\n\
                 class AllocOnly: pass\n\
                 class PyInit:\n    def __init__(self, x): self.x = x\n\
                 @dataclass\n\
                 class DC:\n    x: int\n    y: int = 2\n\
                 BytesIO = io.BytesIO\n\
                 class Tell(io.BytesIO):\n    __init__ = io.BytesIO.tell\n\
                 Exc = ValueError\n\
                 Stop = StopIteration\n",
                None,
                None,
            )
            .unwrap();
        let py_cls = class_named(&mut interp, "PyInit");
        let py_plan = interp.resolve_plain_class_plan(&py_cls).unwrap();
        assert!(py_plan.is_python_init());
        assert!(!py_plan.has_reg_window_fast_path());

        for name in ["AllocOnly", "DC", "BytesIO", "Tell", "date", "Exc", "Stop"] {
            let cls = class_named(&mut interp, name);
            let plan = interp.resolve_plain_class_plan(&cls).unwrap();
            assert!(
                !plan.is_python_init(),
                "{name} must not report is_python_init() == true"
            );
        }
        let dc_cls = class_named(&mut interp, "DC");
        let dc_plan = interp.resolve_plain_class_plan(&dc_cls).unwrap();
        assert!(dc_plan.has_reg_window_fast_path());
        assert!(dc_plan.native_init().is_some());
    }

    #[test]
    fn dataclass_run_positional_and_from_regs_cover_fast_and_fallback_paths() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                "from dataclasses import dataclass, field\n\
                 @dataclass\n\
                 class DC:\n    x: int\n    y: int = 10\n\
                 @dataclass\n\
                 class DCFactory:\n    x: list = field(default_factory=list)\n\
                 @dataclass(kw_only=True)\n\
                 class DCKwOnly:\n    x: int\n\
                 # Warm init_writes caches\n\
                 _ = DC(1, 2)\n\
                 _ = DCFactory()\n",
                None,
                None,
            )
            .unwrap();
        let dc_cls = class_named(&mut interp, "DC");
        let dc_plan = interp.resolve_plain_class_plan(&dc_cls).unwrap();

        // Valid positional construction directly from register window.
        let mut regs = [
            super::Value::py_class(Rc::clone(&dc_cls)),
            super::Value::int(7),
            super::Value::int(9),
        ];
        // SAFETY: `regs` stays alive and exclusively borrowed via `reg_slice`
        // for the calls below.
        let reg_slice =
            unsafe { crate::interpreter::RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        let obj = interp
            .construct_planned_native_init_from_regs(&reg_slice, 3, 0, 2, &dc_cls, &dc_plan)
            .unwrap()
            .expect("warmed plain dataclass must construct from regs");
        assert_eq!(interp.get_attr(&obj, "x").unwrap().as_int(), Some(7));
        assert_eq!(interp.get_attr(&obj, "y").unwrap().as_int(), Some(9));

        // Default parameter omitted.
        let obj_default = interp
            .construct_planned_native_init_from_regs(&reg_slice, 3, 0, 1, &dc_cls, &dc_plan)
            .unwrap()
            .expect("defaulted positional dataclass must construct from regs");
        assert_eq!(
            interp.get_attr(&obj_default, "x").unwrap().as_int(),
            Some(7)
        );
        assert_eq!(
            interp.get_attr(&obj_default, "y").unwrap().as_int(),
            Some(10)
        );

        // Wrong arity (0 args for required x) returns Ok(None) without error.
        assert!(
            interp
                .construct_planned_native_init_from_regs(&reg_slice, 3, 0, 0, &dc_cls, &dc_plan)
                .unwrap()
                .is_none()
        );

        // Unset argument register raises UnboundLocalError.
        let mut unset_regs = [
            super::Value::py_class(Rc::clone(&dc_cls)),
            super::Value::unset(),
        ];
        // SAFETY: `unset_regs` stays alive for the call below.
        let unset_slice = unsafe {
            crate::interpreter::RegSlice::from_raw(unset_regs.as_mut_ptr(), unset_regs.len())
        };
        assert!(
            interp
                .construct_planned_native_init_from_regs(&unset_slice, 2, 0, 1, &dc_cls, &dc_plan)
                .is_err()
        );

        // Hooks armed returns Ok(None).
        interp.vm_hooks_flags |= super::VM_HOOK_PROFILE;
        assert!(
            interp
                .construct_planned_native_init_from_regs(&reg_slice, 3, 0, 2, &dc_cls, &dc_plan)
                .unwrap()
                .is_none()
        );
        interp.vm_hooks_flags &= !super::VM_HOOK_PROFILE;

        // default_factory is NOT callback-free (falls back from regs so
        // call_site_lines is pushed), while direct run_positional still works.
        let fac_cls = class_named(&mut interp, "DCFactory");
        let fac_plan = interp.resolve_plain_class_plan(&fac_cls).unwrap();
        let mut fac_regs = [super::Value::py_class(Rc::clone(&fac_cls))];
        // SAFETY: `fac_regs` stays alive for the call below.
        let fac_slice = unsafe {
            crate::interpreter::RegSlice::from_raw(fac_regs.as_mut_ptr(), fac_regs.len())
        };
        assert!(
            interp
                .construct_planned_native_init_from_regs(&fac_slice, 1, 0, 0, &fac_cls, &fac_plan)
                .unwrap()
                .is_none()
        );
        let (native, func) = fac_plan.native_init().unwrap();
        let inst = interp.allocate_plain_instance(&fac_cls, &fac_plan);
        assert_eq!(
            native
                .run_positional(&mut interp, &func, &inst, &[])
                .unwrap(),
            Some(())
        );
        assert!(matches!(
            interp.get_attr(&inst, "x").unwrap().kind(),
            ValueKind::List(items) if items.is_empty()
        ));

        // Required kw_only returns Ok(None) from run_positional.
        let kw_cls = class_named(&mut interp, "DCKwOnly");
        let kw_plan = interp.resolve_plain_class_plan(&kw_cls).unwrap();
        let (kw_native, kw_func) = kw_plan.native_init().unwrap();
        let kw_inst = interp.allocate_plain_instance(&kw_cls, &kw_plan);
        assert_eq!(
            kw_native
                .run_positional(&mut interp, &kw_func, &kw_inst, &[])
                .unwrap(),
            None
        );
    }
}
