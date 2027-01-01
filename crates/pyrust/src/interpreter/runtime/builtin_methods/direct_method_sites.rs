// Typed direct-dispatch handles for per-site `CallMethod` caches (#3379).
//
// The fast-path domain owns the per-site cache state and its guards; this
// module owns the decision of *which* built-in method a site resolves to and
// how that resolved method is executed.  The fast path never sees a method
// name table, a `pyrust_builtins` spec, or a registry key: it stores the opaque
// `Copy` handles below and hands them back here on every hit.

/// Hot exact-`str` methods cached directly on `Insn::CallMethod` and bound
/// `Insn::Call` sites (#3634, #3829).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectStrMethod {
    Upper,
    Lower,
    Strip,
    Split,
    RSplit,
    Join,
    StartsWith,
    EndsWith,
    Replace,
    Find,
    Format,
}

impl DirectStrMethod {
    #[inline]
    fn resolve(method: &str) -> Option<Self> {
        match method {
            "upper" => Some(Self::Upper),
            "lower" => Some(Self::Lower),
            "strip" => Some(Self::Strip),
            "split" => Some(Self::Split),
            "rsplit" => Some(Self::RSplit),
            "join" => Some(Self::Join),
            "startswith" => Some(Self::StartsWith),
            "endswith" => Some(Self::EndsWith),
            "replace" => Some(Self::Replace),
            "find" => Some(Self::Find),
            "format" => Some(Self::Format),
            _ => None,
        }
    }

    #[inline(always)]
    const fn name(self) -> &'static str {
        match self {
            Self::Upper => "upper",
            Self::Lower => "lower",
            Self::Strip => "strip",
            Self::Split => "split",
            Self::RSplit => "rsplit",
            Self::Join => "join",
            Self::StartsWith => "startswith",
            Self::EndsWith => "endswith",
            Self::Replace => "replace",
            Self::Find => "find",
            Self::Format => "format",
        }
    }
}

/// Per-kind typed route for an exact built-in container method.
#[derive(Clone, Copy, Debug)]
enum DirectContainerRoute {
    List(pyrust_builtins::list::MethodSpec),
    Dict(pyrust_builtins::dict::MethodSpec),
    Set(pyrust_builtins::set::MethodSpec),
    Str(DirectStrMethod),
    Len(DirectLenKind),
}

/// A method on an exact built-in container receiver, resolved once for a
/// `CallMethod` site.
///
/// The handle is valid only for a receiver of the same [`BuiltinContainerKind`]
/// (checked by [`Self::receiver_matches`]); the method name is captured by
/// the typed spec, so the cache key is the call site itself.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DirectContainerMethod {
    kind: BuiltinContainerKind,
    route: DirectContainerRoute,
}

impl DirectContainerMethod {
    /// Resolve `method` on an exact built-in container `receiver`.
    ///
    /// All six exact container types (`list`, `tuple`, `dict`, `set`, `str`,
    /// `bytes`) resolve `"__len__"` onto [`DirectContainerRoute::Len`] (#4162).
    /// `list` / `dict` / `set` publish full typed method specs; `str` caches
    /// its hottest methods (`upper`, `lower`, `strip`, `split`, `rsplit`,
    /// `join`, `startswith`, `endswith`, `replace`, `find`, `format`,
    /// #3634, #3829).  Returns `None` for other receivers/names (non-`__len__`
    /// dunder names, colder `str` / `tuple` / `bytes` methods, unknown names).
    pub(crate) fn resolve(receiver: &Value, method: &str) -> Option<Self> {
        let kind = BuiltinContainerKind::classify(Some(receiver))?;
        if method == "__len__" {
            let len_kind = match kind {
                BuiltinContainerKind::List => DirectLenKind::List,
                BuiltinContainerKind::Tuple => DirectLenKind::Tuple,
                BuiltinContainerKind::Dict => DirectLenKind::Dict,
                BuiltinContainerKind::Set => DirectLenKind::Set,
                BuiltinContainerKind::Str => DirectLenKind::Str,
                BuiltinContainerKind::Bytes => DirectLenKind::Bytes,
            };
            return Some(Self {
                kind,
                route: DirectContainerRoute::Len(len_kind),
            });
        }
        if method.starts_with("__") {
            return None;
        }
        let route = match kind {
            BuiltinContainerKind::List => {
                DirectContainerRoute::List(pyrust_builtins::list::method_spec(method)?)
            }
            BuiltinContainerKind::Dict => {
                DirectContainerRoute::Dict(pyrust_builtins::dict::method_spec(method)?)
            }
            BuiltinContainerKind::Set => {
                DirectContainerRoute::Set(pyrust_builtins::set::method_spec(method)?)
            }
            BuiltinContainerKind::Str => {
                DirectContainerRoute::Str(DirectStrMethod::resolve(method)?)
            }
            BuiltinContainerKind::Tuple | BuiltinContainerKind::Bytes => return None,
        };
        Some(Self { kind, route })
    }

    /// Whether `receiver` is an exact container of the kind this handle was
    /// resolved for.  Subclass instances are `PyInstance`s and never match.
    #[inline(always)]
    pub(crate) fn receiver_matches(self, receiver: Option<&Value>) -> bool {
        BuiltinContainerKind::classify(receiver) == Some(self.kind)
    }

    /// The Python method name this handle dispatches.
    #[inline(always)]
    pub(crate) const fn method_name(self) -> &'static str {
        match self.route {
            DirectContainerRoute::List(spec) => spec.method().name(),
            DirectContainerRoute::Dict(spec) => spec.method().name(),
            DirectContainerRoute::Set(spec) => spec.method().name(),
            DirectContainerRoute::Str(method) => method.name(),
            DirectContainerRoute::Len(_) => "__len__",
        }
    }
}

/// Non-reentrant direct execution tag for hot `collections.deque` instance
/// methods (#3632). Kept opaque to `fast_path`; all method-name recognition
/// and `pyrust_builtins` storage access stay inside `builtin_methods`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectDequeOp {
    Append,
    AppendLeft,
    Pop,
    PopLeft,
}

/// Register-window fast path for a cached native-class `MethodDescriptor`
/// (`re.Match.{span, start, end, group}`, #4162).
///
/// Invoked straight from the caller's register slice with `&receiver` and
/// `&args` when `VM_HOOK_FRAME_EVENTS == 0` and no argument register is unset.
///
/// Contract:
/// - `Ok(Some(val))`: handled completely without Python callbacks.
/// - `Ok(None)`: fall back to the generic `BuiltinDispatchFn` path with zero
///   observable side effects.
/// - `Err(err)`: canonical exception (e.g. `IndexError("no such group")`).
pub(crate) type DirectNativeMethodFastFn =
    fn(&mut Interpreter, &Value, &[Value]) -> Result<Option<Value>>;

/// Process-wide table of register-window fast paths for native-class methods.
/// Read only when a `DirectNativeMethod` or `DirectBoundNativeRoute` is
/// resolved, keeping `interpreter/runtime/` decoupled from `builtin_modules/`.
static DIRECT_NATIVE_METHOD_FAST_FNS: std::sync::RwLock<
    Vec<(&'static str, DirectNativeMethodFastFn)>,
> = std::sync::RwLock::new(Vec::new());

/// Specialized fast-dispatch payload carried by [`DirectNativeMethod`].
#[derive(Clone, Copy, Debug)]
enum DirectNativeFast {
    None,
    Deque(DirectDequeOp),
    Fn(DirectNativeMethodFastFn),
}

/// A native-class instance method (`collections.deque.append`,
/// `re.Match.span`, `Counter.most_common`, …) resolved once for a `CallMethod`
/// site.
///
/// Holds the registry dispatch entry that [`invoke_class_method`] would reach
/// for the resolved unbound `BuiltinFunction`: a method descriptor with no
/// canonical primitive owner and no protocol/legacy special routing.  For
/// those, `invoke_class_method` performs no receiver validation of its own and
/// calls `dispatch([receiver, *args])`, so a cache hit calling the same entry
/// directly is behaviour-identical — it only skips re-resolving the registry
/// key and allocating a receiver `Value`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DirectNativeMethod {
    dispatch: crate::builtin_registry::BuiltinDispatchFn,
    fast: DirectNativeFast,
}

impl DirectNativeMethod {
    /// Register a register-window fast path for the native `MethodDescriptor`
    /// registered under `registry_name` (idempotent: first install wins, #4162).
    pub(crate) fn install_fast_method(registry_name: &'static str, fast: DirectNativeMethodFastFn) {
        let Ok(mut table) = DIRECT_NATIVE_METHOD_FAST_FNS.write() else {
            return;
        };
        if !table.iter().any(|(name, _)| *name == registry_name) {
            table.push((registry_name, fast));
        }
    }

    fn lookup_fast_method(registry_name: &str) -> Option<DirectNativeMethodFastFn> {
        DIRECT_NATIVE_METHOD_FAST_FNS
            .read()
            .ok()?
            .iter()
            .find(|(name, _)| *name == registry_name)
            .map(|(_, fast)| *fast)
    }

    /// Resolve the unbound class attribute a `CallMethod` inline cache
    /// approved for a user/native-class instance.
    pub(crate) fn resolve(unbound: &Value) -> Option<Self> {
        let ValueKind::BuiltinFunction(name) = unbound.kind() else {
            return None;
        };
        let name: &'static str = name;
        let registration = crate::builtin_registry::lookup_registration(name)?;
        let metadata = registration.metadata;
        if metadata.kind != crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
            || metadata.descriptor_owner_tag().is_some()
            || metadata.python_name().starts_with("__")
            || legacy_builtin_protocol_method(name).is_some()
            || is_interpreter_routed_builtin_method(name)
        {
            return None;
        }
        let fast = match name {
            "collections.deque.append" => DirectNativeFast::Deque(DirectDequeOp::Append),
            "collections.deque.appendleft" => DirectNativeFast::Deque(DirectDequeOp::AppendLeft),
            "collections.deque.pop" => DirectNativeFast::Deque(DirectDequeOp::Pop),
            "collections.deque.popleft" => DirectNativeFast::Deque(DirectDequeOp::PopLeft),
            _ => Self::lookup_fast_method(name)
                .map(DirectNativeFast::Fn)
                .unwrap_or(DirectNativeFast::None),
        };
        Some(Self {
            dispatch: registration.dispatch,
            fast,
        })
    }

    /// Resolve an unbound native `MethodDescriptor` `__next__` slot for direct
    /// single-receiver dispatch in `ForIter` (#4016).
    ///
    /// Unlike [`Self::resolve`], this permits `"__next__"` while keeping every
    /// `invoke_class_method` equivalence guard (`call_protocol.rs:388-579`):
    /// - registered `MethodDescriptor` (never `ModuleFunction`, which
    ///   `call_protocol.rs:419-424` invokes unbound via `call_function_expanded`),
    /// - no canonical primitive owner (`descriptor_owner_tag()` and
    ///   `canonical_builtin_descriptor_owner_tag()` both `None`, so
    ///   `call_protocol.rs:150-185` and `432-446` perform no receiver or
    ///   canonical-protocol routing),
    /// - not a legacy protocol sentinel (`call_protocol.rs:447-488`),
    /// - not an interpreter-routed builtin method (`call_protocol.rs:493-525`).
    pub(crate) fn resolve_next_registration(
        unbound: &Value,
    ) -> Option<&'static crate::builtin_registry::BuiltinReg> {
        resolve_receiver_slot_registration(unbound)
    }

    /// Resolve an unbound native `MethodDescriptor` `__init__` slot that a
    /// class construction plan may call directly (#4082).
    ///
    /// The same `invoke_class_method` equivalence guards as
    /// [`Self::resolve_next_registration`], permitting `"__init__"`: for an
    /// accepted value `instantiate_normal_instance`'s `invoke_class_method`
    /// call ends in `registration.dispatch([instance, *args])` with no
    /// receiver validation, backing unwrapping, or protocol routing of its
    /// own.  A `staticmethod` / `classmethod` wrapper is not a
    /// `BuiltinFunction` and a `ModuleFunction` is called unbound, so both
    /// stay on the generic path.
    pub(crate) fn resolve_init_registration(
        unbound: &Value,
    ) -> Option<&'static crate::builtin_registry::BuiltinReg> {
        resolve_receiver_slot_registration(unbound)
    }
}

/// The registry entry `invoke_class_method` calls with the receiver
/// prepended for the unbound special-method slot `unbound`, or `None` when
/// that generic dispatch does anything else first (see
/// [`DirectNativeMethod::resolve_next_registration`] for the guard list).
/// The single owner of that guard set for the `__next__` (#4016) and
/// `__init__` (#4082) direct routes.
fn resolve_receiver_slot_registration(
    unbound: &Value,
) -> Option<&'static crate::builtin_registry::BuiltinReg> {
    let ValueKind::BuiltinFunction(name) = unbound.kind() else {
        return None;
    };
    let registration = crate::builtin_registry::lookup_registration(name)?;
    let metadata = registration.metadata;
    if metadata.kind != crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
        || metadata.descriptor_owner_tag().is_some()
        || crate::interpreter::canonical_builtin_descriptor_owner_tag(unbound, Some(registration))
            .is_some()
        || legacy_builtin_protocol_method(name).is_some()
        || is_interpreter_routed_builtin_method(name)
    {
        return None;
    }
    Some(registration)
}

/// Built-in method keys that `invoke_class_method` routes to an interpreter
/// adapter instead of their registry entry.  They must never be cached as a
/// direct registry dispatch.
fn is_interpreter_routed_builtin_method(name: &str) -> bool {
    matches!(
        name,
        "BaseExceptionGroup.derive"
            | "BaseExceptionGroup.subgroup"
            | "BaseExceptionGroup.split"
            | "module.__init__"
            | "module.__repr__"
    )
}

/// Resolve the registry entry a bound native-class method call reaches when
/// `call_instance_bound_method` re-resolves `unbound` on the receiver class
/// and hands it to `invoke_class_method` (#4024).
///
/// Accepts exactly the `unbound` values for which that generic route ends in
/// `registration.dispatch([receiver, *args])` with no receiver validation,
/// backing unwrapping, or protocol routing of its own:
/// - a registered `MethodDescriptor` (a `ModuleFunction` is called unbound,
///   `call_protocol.rs:419-424`);
/// - no canonical primitive owner (`descriptor_owner_tag()` and
///   `canonical_builtin_descriptor_owner_tag()` both `None`, so
///   `resolve_and_validate_builtin_method` validates nothing and no canonical
///   protocol dunder is routed);
/// - not a primitive builtin method (`"<int|str|list|...>.<name>"`), which
///   `call_instance_bound_method` dispatches on the instance's backing value;
/// - not a dunder, a legacy protocol sentinel, or an interpreter-routed key.
fn resolve_bound_native_registration(
    unbound: &Value,
) -> Option<&'static crate::builtin_registry::BuiltinReg> {
    let ValueKind::BuiltinFunction(name) = unbound.kind() else {
        return None;
    };
    let name: &'static str = name;
    let registration = crate::builtin_registry::lookup_registration(name)?;
    let metadata = registration.metadata;
    if metadata.kind != crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
        || metadata.descriptor_owner_tag().is_some()
        || crate::interpreter::canonical_builtin_descriptor_owner_tag(unbound, Some(registration))
            .is_some()
        || metadata.python_name().starts_with("__")
        || legacy_builtin_protocol_method(name).is_some()
        || is_interpreter_routed_builtin_method(name)
        || name
            .split_once('.')
            .is_some_and(|(owner, _)| is_subclassable_builtin_type_name(owner))
    {
        return None;
    }
    Some(registration)
}

/// Validated zero-clone dispatch payload returned by
/// [`DirectBoundNativeRoute::validate_no_clone_from_verified_state`].
pub(crate) type ValidatedBoundNativeNoCloneHit = (
    &'static crate::builtin_registry::BuiltinReg,
    Option<DirectNativeMethodFastFn>,
    bool,
);

/// Receiver check status of a [`DirectBoundNativeRoute`] without cloning the
/// receiver.
enum NativeRouteGuardStatus {
    /// Same class allocation and class stamp: the resolved decision holds.
    Valid,
    /// The receiver is not an instance of the resolved class (its
    /// `__class__` was reassigned, or another receiver reached the site).
    OtherClass,
    /// Same class, but some class was mutated since the route was resolved.
    Stale,
}

/// Receiver check of a [`DirectBoundNativeRoute`] at call time.
enum NativeRouteGuard {
    /// Same class allocation and class stamp: the resolved decision holds.
    Valid(Value),
    /// The receiver is not an instance of the resolved class (its
    /// `__class__` was reassigned, or another receiver reached the site).
    OtherClass,
    /// Same class, but some class was mutated since the route was resolved.
    Stale,
}

/// Per-site route for a bound method of a native `pyrust_module` class
/// instance called at an `Insn::Call` site (`m = sio.readline; m()`,
/// `ap = arr.append; ap(x)`, #4024).
///
/// A bound built-in method on a `PyInstance` stores only its name; every call
/// re-resolves that name on the receiver's *current* class
/// (`call_instance_bound_method`: `lookup_class_attr` then
/// `invoke_class_method`).  This route memoizes the outcome of that lookup
/// under the same invalidation contract as the `CallMethod` native-method
/// cache: the receiver class allocation (held weakly, so a cached site never
/// keeps a class alive and a freed address can never be reused while the
/// route exists), the class `mutation_version`, and the global class epoch.
/// Any class-attribute write or delete anywhere in the MRO bumps the epoch,
/// so a matching stamp proves `lookup_class_attr` would return the same
/// value.  A Python override patched onto the class after binding therefore
/// still wins, exactly as on the generic path.
///
/// `registration` is `None` when that lookup does not end in a direct
/// registry dispatch (a Python override, a primitive builtin method, a
/// missing attribute, ...): the site then calls the bound method through the
/// generic path, without re-probing the class on every call.
pub(crate) struct DirectBoundNativeRoute {
    /// The bound method's name (`BoundMethodState::name`).
    method: Box<str>,
    class_ptr: std::rc::Weak<RefCell<PyClass>>,
    class_version: std::cell::Cell<u64>,
    epoch: std::cell::Cell<u64>,
    registration: Option<&'static crate::builtin_registry::BuiltinReg>,
    /// Optional register-window fast path installed for `registration.name`
    /// (e.g. `re.Match.{span, start, end, group}`, #4162).
    fast_method: Option<DirectNativeMethodFastFn>,
    /// Whether this bound native method reads the caller's live VM line/PC
    /// (`logging.Logger.*` / `logging.LoggerAdapter.*`, mirroring
    /// `publish_frame_line_for_builtin`).
    publishes_vm_line: bool,
}

impl std::fmt::Debug for DirectBoundNativeRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectBoundNativeRoute")
            .field("method", &self.method)
            .field("class_ptr", &self.class_ptr.as_ptr())
            .field("class_version", &self.class_version.get())
            .field("epoch", &self.epoch.get())
            .field("registration", &self.registration.map(|reg| reg.name))
            .finish()
    }
}

impl DirectBoundNativeRoute {
    /// Resolve the route for a bound method named `method` whose receiver is
    /// a `PyInstance`.  Dunder names keep their dedicated generic routing.
    fn resolve(method: &str, receiver: &Value) -> Option<Self> {
        if method.starts_with("__") {
            return None;
        }
        let ValueKind::PyInstance(instance) = receiver.kind() else {
            return None;
        };
        let class = Rc::clone(&instance.try_borrow().ok()?.class);
        let (class_version, epoch) =
            pyrust_core::class_cache_stamp(class.try_borrow().ok()?.mutation_version.get())?;
        // `lookup_class_attr` runs no Python code, so the stamp read above is
        // the one this decision was derived under.
        let registration = lookup_class_attr(&class, method)
            .as_ref()
            .and_then(resolve_bound_native_registration);
        let publishes_vm_line = registration.is_some_and(|reg| {
            matches!(
                method,
                "debug"
                    | "info"
                    | "warning"
                    | "warn"
                    | "error"
                    | "exception"
                    | "critical"
                    | "fatal"
                    | "log"
                    | "_log"
                    | "findCaller"
            ) && reg.name.starts_with("logging.")
        });
        let fast_method =
            registration.and_then(|reg| DirectNativeMethod::lookup_fast_method(reg.name));
        Some(Self {
            method: method.into(),
            class_ptr: Rc::downgrade(&class),
            class_version: std::cell::Cell::new(class_version),
            epoch: std::cell::Cell::new(epoch),
            registration,
            fast_method,
            publishes_vm_line,
        })
    }

    /// Whether `receiver` is an instance of the class this route was resolved
    /// on.  The route's weak reference keeps that allocation reserved, so a
    /// pointer match identifies the same live class.
    #[inline(always)]
    fn is_class_of(&self, receiver: &Value) -> bool {
        let Some(instance) = receiver.as_py_instance_rc() else {
            return false;
        };
        instance.try_borrow().is_ok_and(|instance| {
            std::ptr::eq(Rc::as_ptr(&instance.class), self.class_ptr.as_ptr())
        })
    }

    /// Re-validate the receiver class identity and class stamp without cloning
    /// the receiver.
    #[inline(always)]
    fn guard_no_clone(&self, receiver: &Value) -> NativeRouteGuardStatus {
        let Some(instance) = receiver.as_py_instance_rc() else {
            return NativeRouteGuardStatus::OtherClass;
        };
        let Ok(borrowed) = instance.try_borrow() else {
            return NativeRouteGuardStatus::OtherClass;
        };
        // `self.class_ptr` is a `Weak`, keeping the `RcBox` allocation reserved,
        // so pointer equality against a live `Rc` proves both identity and liveness.
        if !std::ptr::eq(Rc::as_ptr(&borrowed.class), self.class_ptr.as_ptr()) {
            return NativeRouteGuardStatus::OtherClass;
        }
        let Ok(class) = borrowed.class.try_borrow() else {
            return NativeRouteGuardStatus::OtherClass;
        };
        if pyrust_core::class_cache_stamp_matches(
            class.mutation_version.get(),
            self.class_version.get(),
            self.epoch.get(),
        ) {
            NativeRouteGuardStatus::Valid
        } else {
            NativeRouteGuardStatus::Stale
        }
    }

    /// Re-validate the receiver class identity and class stamp, cloning the
    /// receiver for dispatch when both still match.
    #[inline(always)]
    fn guard(&self, receiver: &Value) -> NativeRouteGuard {
        match self.guard_no_clone(receiver) {
            NativeRouteGuardStatus::Valid => NativeRouteGuard::Valid(receiver.clone()),
            NativeRouteGuardStatus::OtherClass => NativeRouteGuard::OtherClass,
            NativeRouteGuardStatus::Stale => NativeRouteGuard::Stale,
        }
    }

    /// Re-stamp a stale route in place when re-resolving `self.method` on the
    /// receiver's (unchanged) class yields the same decision.  Returns `false`
    /// when the decision changed, so the site must store a fresh route.
    fn refresh(&self, receiver: &Value) -> bool {
        let ValueKind::PyInstance(instance) = receiver.kind() else {
            return false;
        };
        let Ok(borrowed) = instance.try_borrow() else {
            return false;
        };
        let class = Rc::clone(&borrowed.class);
        drop(borrowed);
        if !std::ptr::eq(Rc::as_ptr(&class), self.class_ptr.as_ptr()) {
            return false;
        }
        let Some((class_version, epoch)) = class
            .try_borrow()
            .ok()
            .and_then(|class| pyrust_core::class_cache_stamp(class.mutation_version.get()))
        else {
            return false;
        };
        let registration = lookup_class_attr(&class, &self.method)
            .as_ref()
            .and_then(resolve_bound_native_registration);
        let unchanged = match (registration, self.registration) {
            (Some(fresh), Some(cached)) => std::ptr::eq(fresh, cached),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            self.class_version.set(class_version);
            self.epoch.set(epoch);
        }
        unchanged
    }

    /// Validate this cached native route directly from a `BuiltinState` cell
    /// already proved to hold `BoundMethodState` under one `state.borrow()`
    /// (#4141, #4162, #4200), without `<dyn Any>::type_id()` and without
    /// cloning `receiver` (keeping the caller's hit enum `Copy` / zero-`Drop`).
    ///
    /// # Safety
    /// Caller must guarantee (via a verified weak `BoundMethodState` cache
    /// identity or `is_bound_method_ops`) that `state` holds `BoundMethodState`.
    ///
    /// Returns:
    /// - `Some(Some((registration, fast_method, publishes_vm_line)))` —
    ///   valid dispatching hit ready to invoke without re-reading the call cache.
    /// - `Some(None)` — valid declined route (Python override or primitive
    ///   backing method); caller invokes generically without re-probing.
    /// - `None` — receiver class or class lookup changed; site must re-resolve.
    #[inline(always)]
    pub(crate) unsafe fn validate_no_clone_from_verified_state(
        &self,
        state: &std::cell::RefCell<Box<dyn std::any::Any>>,
    ) -> Option<Option<ValidatedBoundNativeNoCloneHit>> {
        // SAFETY: Caller guarantees `state` holds `BoundMethodState`.
        unsafe {
            pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| {
                let receiver = &bound.receiver;
                let guard = match self.guard_no_clone(receiver) {
                    NativeRouteGuardStatus::Stale if self.refresh(receiver) => {
                        self.guard_no_clone(receiver)
                    }
                    guard => guard,
                };
                match guard {
                    NativeRouteGuardStatus::Valid => Some(
                        self.registration
                            .map(|reg| (reg, self.fast_method, self.publishes_vm_line)),
                    ),
                    NativeRouteGuardStatus::OtherClass | NativeRouteGuardStatus::Stale => None,
                }
            })
        }
    }
}

/// Exact receiver kind for a direct zero-arg bound `__len__` call (`xs.__len__()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectLenKind {
    List,
    Tuple,
    Dict,
    Set,
    Str,
    Bytes,
    Range,
    Deque,
}

impl DirectLenKind {
    #[inline]
    fn classify(receiver: &Value) -> Option<Self> {
        match receiver.kind() {
            ValueKind::List(_) => Some(Self::List),
            ValueKind::Tuple(_) => Some(Self::Tuple),
            ValueKind::Dict(_) => Some(Self::Dict),
            ValueKind::Set(_) => Some(Self::Set),
            ValueKind::Str(_) => Some(Self::Str),
            ValueKind::Bytes(_) => Some(Self::Bytes),
            ValueKind::Range { .. } => Some(Self::Range),
            ValueKind::PyInstance(_) if crate::interpreter::is_exact_deque_value(receiver) => {
                Some(Self::Deque)
            }
            _ => None,
        }
    }

    #[inline]
    fn try_len(self, receiver: &Value) -> Option<Value> {
        let len = match self {
            Self::List => receiver.list_len()? as i64,
            Self::Tuple => receiver.as_tuple()?.len() as i64,
            Self::Dict => receiver.dict_len()? as i64,
            Self::Set => receiver.set_len()? as i64,
            Self::Str => {
                if !receiver.is_str() {
                    return None;
                }
                receiver.str_codepoint_len() as i64
            }
            Self::Bytes => receiver.as_bytes()?.len() as i64,
            Self::Range => {
                let (start, stop, step) = receiver.as_range()?;
                i64::try_from(crate::value::range_len(start, stop, step)).ok()?
            }
            Self::Deque => {
                let inst = receiver.as_py_instance_rc()?;
                pyrust_builtins::deque_storage::try_instance_len(&inst.borrow())? as i64
            }
        };
        Some(Value::int(len))
    }
}

/// Pre-resolved compact opaque dispatch handle for a bound built-in method
/// called at an `Insn::Call` site (`ap = out.append; ap(x)`,
/// `f = xs.__len__; f()`, `da = dq.append; da(x)`, issue #3678;
/// `m = sio.readline; m()`, issue #4024).
///
/// Flattened into a single `Copy` enum (`<= 8 B`, #4162) so hot bound-method
/// dispatch executes one flat jump-table switch without nested route/kind/spec
/// branches. Explicit descriptor bindings (`target_descriptor.is_some()`),
/// dunder methods of `PyInstance` receivers, and non-`PyInstance` receivers
/// without a typed route decline to resolve and stay on the generic path.
#[derive(Clone, Copy, Debug)]
pub(crate) enum DirectBoundMethod {
    // Hot container & deque mutators / lookups
    ListAppend,
    DictGet,
    SetAdd,
    DequeAppend,
    DequeAppendLeft,
    ListPop,
    DequePop,
    DequePopLeft,
    // Direct 0-arg `__len__`
    LenList,
    LenTuple,
    LenDict,
    LenSet,
    LenStr,
    LenBytes,
    LenRange,
    LenDeque,
    // Hot exact-`str` methods
    StrUpper,
    StrLower,
    StrStrip,
    StrSplit,
    StrRSplit,
    StrJoin,
    StrStartsWith,
    StrEndsWith,
    StrReplace,
    StrFind,
    // Colder container methods that keep their typed `DirectContainerMethod`
    ColdContainer(DirectContainerMethod),
    /// Bound method of a native-class (or other `PyInstance`) receiver
    /// (#4024).  The guarded [`DirectBoundNativeRoute`] lives beside this
    /// marker in the call-site cache entry, and the probe hands it out as its
    /// own token, so this handle stays a small `Copy` value.
    Native,
    /// Bound `send` method of a plain `GeneratorKind::Generator` (#4141),
    /// dispatched to the in-loop generator-drive trampoline on 1-arg calls.
    GenSend,
}

impl DirectBoundMethod {
    #[inline]
    const fn from_container(c: DirectContainerMethod) -> Self {
        match c.route {
            DirectContainerRoute::List(spec) => match spec.method() {
                pyrust_builtins::list::Method::Append => Self::ListAppend,
                pyrust_builtins::list::Method::Pop => Self::ListPop,
                _ => Self::ColdContainer(c),
            },
            DirectContainerRoute::Dict(spec) => match spec.method() {
                pyrust_builtins::dict::Method::Get => Self::DictGet,
                _ => Self::ColdContainer(c),
            },
            DirectContainerRoute::Set(spec) => match spec.method() {
                pyrust_builtins::set::Method::Add => Self::SetAdd,
                _ => Self::ColdContainer(c),
            },
            DirectContainerRoute::Str(method) => match method {
                DirectStrMethod::Upper => Self::StrUpper,
                DirectStrMethod::Lower => Self::StrLower,
                DirectStrMethod::Strip => Self::StrStrip,
                DirectStrMethod::Split => Self::StrSplit,
                DirectStrMethod::RSplit => Self::StrRSplit,
                DirectStrMethod::Join => Self::StrJoin,
                DirectStrMethod::StartsWith => Self::StrStartsWith,
                DirectStrMethod::EndsWith => Self::StrEndsWith,
                DirectStrMethod::Replace => Self::StrReplace,
                DirectStrMethod::Find => Self::StrFind,
                DirectStrMethod::Format => Self::ColdContainer(c),
            },
            DirectContainerRoute::Len(kind) => Self::from_len_kind(kind),
        }
    }

    #[inline]
    const fn from_len_kind(kind: DirectLenKind) -> Self {
        match kind {
            DirectLenKind::List => Self::LenList,
            DirectLenKind::Tuple => Self::LenTuple,
            DirectLenKind::Dict => Self::LenDict,
            DirectLenKind::Set => Self::LenSet,
            DirectLenKind::Str => Self::LenStr,
            DirectLenKind::Bytes => Self::LenBytes,
            DirectLenKind::Range => Self::LenRange,
            DirectLenKind::Deque => Self::LenDeque,
        }
    }

    /// Reconstruct the [`DirectContainerMethod`] for any flattened container
    /// variant on the cold fallback path (`call_direct_bound_method_slow`),
    /// preserving exact `TypeError` arity diagnostics without growing
    /// `DirectBoundMethod` beyond 8 bytes.
    #[cold]
    fn to_container(self) -> Option<DirectContainerMethod> {
        let (kind, route) = match self {
            Self::ListAppend => (
                BuiltinContainerKind::List,
                DirectContainerRoute::List(pyrust_builtins::list::method_spec("append")?),
            ),
            Self::ListPop => (
                BuiltinContainerKind::List,
                DirectContainerRoute::List(pyrust_builtins::list::method_spec("pop")?),
            ),
            Self::DictGet => (
                BuiltinContainerKind::Dict,
                DirectContainerRoute::Dict(pyrust_builtins::dict::method_spec("get")?),
            ),
            Self::SetAdd => (
                BuiltinContainerKind::Set,
                DirectContainerRoute::Set(pyrust_builtins::set::method_spec("add")?),
            ),
            Self::StrUpper => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::Upper),
            ),
            Self::StrLower => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::Lower),
            ),
            Self::StrStrip => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::Strip),
            ),
            Self::StrSplit => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::Split),
            ),
            Self::StrRSplit => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::RSplit),
            ),
            Self::StrJoin => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::Join),
            ),
            Self::StrStartsWith => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::StartsWith),
            ),
            Self::StrEndsWith => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::EndsWith),
            ),
            Self::StrReplace => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::Replace),
            ),
            Self::StrFind => (
                BuiltinContainerKind::Str,
                DirectContainerRoute::Str(DirectStrMethod::Find),
            ),
            Self::ColdContainer(c) => return Some(c),
            _ => return None,
        };
        Some(DirectContainerMethod { kind, route })
    }

    /// Whether `value` is a bound built-in method object (`BoundMethodOps`).
    #[inline]
    pub(crate) fn is_bound_builtin_method(value: &Value) -> bool {
        pyrust_builtins::bound_method::is_bound_method(value)
    }

    /// Whether this handle represents a bound plain-generator `.send` method (#4141).
    #[inline(always)]
    pub(crate) const fn is_gen_send(self) -> bool {
        matches!(self, Self::GenSend)
    }

    /// Extract the plain `GeneratorCell` from a bound `.send` method's
    /// `BoundMethodState` without decoding `Value::kind()` again (#4141).
    #[inline]
    pub(crate) fn extract_bound_plain_generator_send(
        state: &std::cell::RefCell<Box<dyn std::any::Any>>,
    ) -> Option<Rc<crate::interpreter::GeneratorCell>> {
        let borrow = state.try_borrow().ok()?;
        let bound = borrow.downcast_ref::<pyrust_builtins::bound_method::BoundMethodState>()?;
        if bound.target_descriptor.is_some() || bound.name.as_str() != "send" {
            return None;
        }
        match bound.receiver.kind() {
            ValueKind::Generator(gen_state)
                if gen_state.kind() == pyrust_core::GeneratorKind::Generator =>
            {
                Some(Rc::clone(gen_state))
            }
            _ => None,
        }
    }

    /// Resolve a bound built-in method `Value` into a reusable direct handle,
    /// paired with the guarded route a `Native` handle dispatches through
    /// (`None` for the typed routes).
    pub(crate) fn resolve(function: &Value) -> Option<(Self, Option<Rc<DirectBoundNativeRoute>>)> {
        pyrust_builtins::bound_method::with_bound_method(
            function,
            |method, receiver, target_descriptor| {
                if target_descriptor.is_some() {
                    return None;
                }
                if method == "send" && crate::interpreter::is_plain_generator_value(receiver) {
                    return Some((Self::GenSend, None));
                }
                if method == "__len__" {
                    return DirectLenKind::classify(receiver)
                        .map(|k| (Self::from_len_kind(k), None));
                }
                if let Some(container) = DirectContainerMethod::resolve(receiver, method) {
                    return Some((Self::from_container(container), None));
                }
                if crate::interpreter::is_exact_deque_value(receiver) {
                    let handle = match method {
                        "append" => Some(Self::DequeAppend),
                        "appendleft" => Some(Self::DequeAppendLeft),
                        "pop" => Some(Self::DequePop),
                        "popleft" => Some(Self::DequePopLeft),
                        _ => None,
                    };
                    if let Some(handle) = handle {
                        return Some((handle, None));
                    }
                }
                DirectBoundNativeRoute::resolve(method, receiver)
                    .map(|route| (Self::Native, Some(Rc::new(route))))
            },
        )
        .flatten()
    }

    /// Whether a distinct bound-method `Value` at the same call site (e.g.
    /// `for xs in lists: ap = xs.append; ap(x)`) targets the exact same method
    /// and receiver kind as this cached handle.  A `Native` handle matches
    /// through its cached `native` route: same method name and the receiver
    /// is an instance of the route's class.
    #[inline]
    pub(crate) fn matches_bound_method_value(
        self,
        function: &Value,
        native: Option<&DirectBoundNativeRoute>,
    ) -> bool {
        let ValueKind::BuiltinObject { ops, state } = function.kind() else {
            return false;
        };
        self.matches_bound_method_ops_state(ops, state, native)
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn matches_bound_method(
        self,
        function: &Value,
        native: Option<&DirectBoundNativeRoute>,
    ) -> bool {
        self.matches_bound_method_value(function, native)
    }

    /// Zero-`TypeId` `BuiltinObject` form of [`Self::matches_bound_method_value`]
    /// using verified `BoundMethodOps` pointer identity (#4162).
    #[inline]
    pub(crate) fn matches_bound_method_ops_state(
        self,
        ops: &dyn pyrust_core::BuiltinTypeOps,
        state: &std::cell::RefCell<Box<dyn std::any::Any>>,
        native: Option<&DirectBoundNativeRoute>,
    ) -> bool {
        if !pyrust_builtins::bound_method::is_bound_method_ops(ops) {
            return false;
        }
        // SAFETY: `is_bound_method_ops(ops)` proves `state` holds `BoundMethodState`.
        unsafe {
            pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| {
                if bound.target_descriptor.is_some() {
                    return false;
                }
                let method = bound.name.as_str();
                let receiver = &bound.receiver;
                match self {
                    Self::ListAppend => method == "append" && receiver.is_list(),
                    Self::ListPop => method == "pop" && receiver.is_list(),
                    Self::DictGet => method == "get" && receiver.get_dict_rc().is_some(),
                    Self::SetAdd => {
                        method == "add"
                            && matches!(receiver.as_opaque(), Some(pyrust_core::Opaque::Set(_)))
                    }
                    Self::DequeAppend => {
                        method == "append" && crate::interpreter::is_exact_deque_value(receiver)
                    }
                    Self::DequeAppendLeft => {
                        method == "appendleft" && crate::interpreter::is_exact_deque_value(receiver)
                    }
                    Self::DequePop => {
                        method == "pop" && crate::interpreter::is_exact_deque_value(receiver)
                    }
                    Self::DequePopLeft => {
                        method == "popleft" && crate::interpreter::is_exact_deque_value(receiver)
                    }
                    Self::LenList => method == "__len__" && receiver.is_list(),
                    Self::LenTuple => method == "__len__" && receiver.as_tuple().is_some(),
                    Self::LenDict => method == "__len__" && receiver.get_dict_rc().is_some(),
                    Self::LenSet => {
                        method == "__len__"
                            && matches!(receiver.as_opaque(), Some(pyrust_core::Opaque::Set(_)))
                    }
                    Self::LenStr => method == "__len__" && receiver.is_str(),
                    Self::LenBytes => method == "__len__" && receiver.as_bytes().is_some(),
                    Self::LenRange => method == "__len__" && receiver.as_range().is_some(),
                    Self::LenDeque => {
                        method == "__len__" && crate::interpreter::is_exact_deque_value(receiver)
                    }
                    Self::StrUpper => method == "upper" && receiver.is_str(),
                    Self::StrLower => method == "lower" && receiver.is_str(),
                    Self::StrStrip => method == "strip" && receiver.is_str(),
                    Self::StrSplit => method == "split" && receiver.is_str(),
                    Self::StrRSplit => method == "rsplit" && receiver.is_str(),
                    Self::StrJoin => method == "join" && receiver.is_str(),
                    Self::StrStartsWith => method == "startswith" && receiver.is_str(),
                    Self::StrEndsWith => method == "endswith" && receiver.is_str(),
                    Self::StrReplace => method == "replace" && receiver.is_str(),
                    Self::StrFind => method == "find" && receiver.is_str(),
                    Self::ColdContainer(handle) => {
                        method == handle.method_name() && handle.receiver_matches(Some(receiver))
                    }
                    Self::Native => native.is_some_and(|route| {
                        *route.method == *method && route.is_class_of(receiver)
                    }),
                    Self::GenSend => {
                        method == "send" && crate::interpreter::is_plain_generator_value(receiver)
                    }
                }
            })
        }
    }
}

#[cfg(test)]
impl DirectBoundNativeRoute {
    /// Whether this route dispatches to a registry entry (`false`: declined,
    /// the site calls generically).
    pub(crate) fn dispatches(&self) -> bool {
        self.registration.is_some()
    }
}

/// Pure non-reentrant `dict.get(key[, default])` lookup for exact dicts when
/// the key cannot trigger user `__hash__` or `__eq__`.
#[inline]
fn try_pure_dict_get(receiver: &Value, key: &Value, default: Option<&Value>) -> Option<Value> {
    let dict = receiver.as_dict()?;
    if key.as_inline_int().is_some() || key.is_str() {
        if dict.may_have_object_key() {
            return None;
        }
        let probe = pyrust_core::ValueKeyRef::try_new(key)?;
        return Some(match dict.get(&probe) {
            Some(v) => v.clone(),
            None => default.cloned().unwrap_or_else(Value::none),
        });
    }
    let probe = pyrust_core::ValueKeyRef::try_new(key)?;
    if !dict.may_have_dynamic_key()
        || (!matches!(
            key.kind(),
            ValueKind::Tuple(_) | ValueKind::BuiltinObject { .. }
        ) && !dict.may_have_object_key())
    {
        return Some(match dict.get(&probe) {
            Some(v) => v.clone(),
            None => default.cloned().unwrap_or_else(Value::none),
        });
    }
    None
}

#[cold]
#[inline(never)]
fn empty_deque_pop_error() -> PyError {
    PyError::named("IndexError", "pop from an empty deque".to_string())
}

/// Bit-test for `Py_UNICODE_ISSPACE` on an ASCII byte (`\t\n\x0b\x0c\r`,
/// `\x1c`..=`\x1f`, and space).
#[inline(always)]
fn is_py_ascii_space_byte(c: u8) -> bool {
    const PY_ASCII_SPACE_MASK: u64 = (0b1_1111 << 0x09) | (0b1111 << 0x1C) | (1 << 0x20);
    c <= 0x20 && ((PY_ASCII_SPACE_MASK >> c) & 1) != 0
}

#[cold]
#[inline(never)]
fn str_upper_unicode(s: &str) -> Value {
    Value::string(pyrust_builtins::string::unicode_upper(s))
}

#[cold]
#[inline(never)]
fn str_lower_unicode(s: &str) -> Value {
    Value::string(pyrust_builtins::string::unicode_lower(s))
}

/// Direct 0-arg `s.upper()` for exact `str` receivers (#3829).
/// Fills the NaN-boxed inline or owned string buffer in a single pass for
/// ASCII receivers (zero intermediate `String` allocation) and delegates
/// non-ASCII receivers to `pyrust_builtins::string::unicode_upper`.
#[inline]
fn str_upper_exact(receiver: &Value) -> Value {
    let s = receiver.as_str().unwrap();
    if receiver.str_is_ascii() {
        let src = s.as_bytes();
        // SAFETY: uppercasing ASCII bytes produces valid ASCII UTF-8 of the
        // exact same length, and every byte in `buf` is initialized.
        unsafe {
            Value::string_from_fill(src.len(), |buf| {
                for (dst, &b) in buf.iter_mut().zip(src) {
                    *dst = b.to_ascii_uppercase();
                }
                Some(true)
            })
        }
    } else {
        str_upper_unicode(s)
    }
}

/// Direct 0-arg `s.lower()` for exact `str` receivers (#3829).
#[inline]
fn str_lower_exact(receiver: &Value) -> Value {
    let s = receiver.as_str().unwrap();
    if receiver.str_is_ascii() {
        let src = s.as_bytes();
        // SAFETY: lowercasing ASCII bytes produces valid ASCII UTF-8 of the
        // exact same length, and every byte in `buf` is initialized.
        unsafe {
            Value::string_from_fill(src.len(), |buf| {
                for (dst, &b) in buf.iter_mut().zip(src) {
                    *dst = b.to_ascii_lowercase();
                }
                Some(true)
            })
        }
    } else {
        str_lower_unicode(s)
    }
}

#[cold]
#[inline(never)]
fn str_strip_whitespace_unicode(receiver: &Value, s: &str) -> Value {
    let mut start = 0usize;
    let mut end = s.len();
    while let Some((cp, next)) = pyrust_core::cesu8_next_codepoint(s, start) {
        if !pyrust_builtins::string::is_python_space_cp(cp) {
            break;
        }
        start = next;
    }
    while end > start {
        match pyrust_core::cesu8_prev_codepoint(s, end) {
            Some((cp, prev)) if pyrust_builtins::string::is_python_space_cp(cp) => {
                end = prev;
            }
            _ => break,
        }
    }
    if end - start == s.len() {
        receiver.clone()
    } else {
        receiver.string_slice(start, end)
    }
}

/// Direct 0-arg `s.strip()` (or `s.strip(None)`) for exact `str` receivers (#3829).
#[inline]
fn str_strip_whitespace_exact(receiver: &Value) -> Value {
    let s = receiver.as_str().unwrap();
    if !receiver.str_is_ascii() {
        return str_strip_whitespace_unicode(receiver, s);
    }
    let b = s.as_bytes();
    let mut start = 0usize;
    let mut end = b.len();
    while start < end && is_py_ascii_space_byte(b[start]) {
        start += 1;
    }
    while end > start && is_py_ascii_space_byte(b[end - 1]) {
        end -= 1;
    }
    if end - start == b.len() {
        receiver.clone()
    } else {
        receiver.string_slice(start, end)
    }
}

/// Direct 1-arg `s.strip(chars)` for exact `str` receivers with `None` or
/// ASCII exact-`str` `chars` (#3829). Defers non-ASCII `chars`, `str`
/// subclasses, and wrong-type arguments to `call_str_method`.
#[inline]
fn try_str_strip_1arg(receiver: &Value, arg: &Value) -> Option<Value> {
    if arg.is_none() {
        return Some(str_strip_whitespace_exact(receiver));
    }
    let chars = arg.as_str()?;
    let s = receiver.as_str().unwrap();
    if chars.is_empty() {
        return Some(receiver.clone());
    }
    let b = s.as_bytes();
    let mut start = 0usize;
    let mut end = b.len();
    if chars.len() == 1 {
        // A 1-byte `&str` is strictly ASCII (< 0x80), which never appears as a
        // continuation or lead byte of any multi-byte UTF-8/CESU-8 sequence.
        let needle = chars.as_bytes()[0];
        while start < end && b[start] == needle {
            start += 1;
        }
        while end > start && b[end - 1] == needle {
            end -= 1;
        }
    } else if chars.is_ascii() {
        let mut bitmap = [0u64; 2];
        for byte in chars.bytes() {
            bitmap[(byte >> 6) as usize] |= 1u64 << (byte & 63);
        }
        while start < end {
            let c = b[start];
            if c >= 0x80 || (bitmap[(c >> 6) as usize] & (1u64 << (c & 63))) == 0 {
                break;
            }
            start += 1;
        }
        while end > start {
            let c = b[end - 1];
            if c >= 0x80 || (bitmap[(c >> 6) as usize] & (1u64 << (c & 63))) == 0 {
                break;
            }
            end -= 1;
        }
    } else {
        return None;
    }
    if end - start == b.len() {
        Some(receiver.clone())
    } else {
        Some(receiver.string_slice(start, end))
    }
}

/// Direct 1-arg `s.startswith(prefix)` / `s.endswith(suffix)` for exact `str`
/// receivers with exact `str` or tuple-of-exact-`str` arguments (#3829).
#[inline]
fn try_str_affix_1arg(receiver: &Value, arg: &Value, is_prefix: bool) -> Option<Value> {
    let s = receiver.as_str().unwrap();
    if let Some(p) = arg.as_str() {
        let matched = if is_prefix {
            s.starts_with(p)
        } else {
            s.ends_with(p)
        };
        return Some(Value::bool_(matched));
    }
    if let ValueKind::Tuple(affixes) = arg.kind() {
        for item in affixes.iter() {
            let p = item.as_str()?;
            let matched = if is_prefix {
                s.starts_with(p)
            } else {
                s.ends_with(p)
            };
            if matched {
                return Some(Value::bool_(true));
            }
        }
        return Some(Value::bool_(false));
    }
    None
}

/// Direct 1-arg `s.find(sub)` for exact `str` receivers and exact `str`
/// needles (#3829).
#[inline]
fn try_str_find_1arg(receiver: &Value, arg: &Value) -> Option<Value> {
    let sub = arg.as_str()?;
    if sub.is_empty() {
        return Some(Value::int(0));
    }
    let s = receiver.as_str().unwrap();
    match s.find(sub) {
        Some(byte_pos) => {
            let idx = if receiver.str_is_ascii() || s[..byte_pos].is_ascii() {
                byte_pos
            } else {
                pyrust_core::str_codepoint_count(&s[..byte_pos])
            };
            Some(Value::int(idx as i64))
        }
        None => Some(Value::int(-1)),
    }
}

/// Direct 2-arg `s.replace(old, new)` for exact `str` receivers and non-empty
/// exact `str` needles (#3829). Empty needles and non-exact-`str` arguments
/// defer to `call_str_method`.
#[inline]
fn try_str_replace_2arg(receiver: &Value, old_val: &Value, new_val: &Value) -> Option<Value> {
    let old = old_val.as_str()?;
    let new = new_val.as_str()?;
    if old == new {
        return Some(receiver.clone());
    }
    if old.is_empty() {
        return None;
    }
    let s = receiver.as_str().unwrap();
    let mut matches = s.match_indices(old);
    let Some((first_start, first_part)) = matches.next() else {
        return Some(receiver.clone());
    };
    let mut result = String::with_capacity(s.len());
    result.push_str(&s[..first_start]);
    result.push_str(new);
    let mut last_end = first_start + first_part.len();
    for (start, part) in matches {
        result.push_str(&s[last_end..start]);
        result.push_str(new);
        last_end = start + part.len();
    }
    result.push_str(&s[last_end..]);
    Some(Value::string(result))
}

/// Outcome of attempting a non-reentrant direct native-method call while the
/// caller already holds a shared `&PyInstance` borrow (`collections.deque`
/// push/pop, #4200).
///
/// Any evicted or rejected `Value` is returned in `deferred_drop` so the
/// caller drops it **after** releasing its `RefCell<PyInstance>` and site-cache
/// borrows (ensuring `__del__` / weakref finalizers never observe an active
/// `RefCell` borrow).
pub(crate) enum DirectBorrowedNativeOutcome {
    Done {
        result: Result<Value>,
        deferred_drop: Option<Value>,
    },
    NotHandled {
        deferred_drop: Option<Value>,
    },
}

impl Interpreter {
    /// Execute a cached exact-container method with positional `pos`.
    ///
    /// Equivalent to `dispatch_builtin_container_method(kind, receiver,
    /// method, pos, {}, false)` for the non-dunder `method` the handle was
    /// resolved from, minus the name match and generic dunder routing.
    pub(crate) fn call_direct_container_method(
        &mut self,
        handle: DirectContainerMethod,
        receiver: Value,
        pos: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
        match handle.route {
            DirectContainerRoute::List(spec) => {
                let kw = PyDict::default();
                self.dispatch_list_container_spec(receiver, spec, pos.into_vec(), &kw)
            }
            DirectContainerRoute::Dict(spec) => {
                let kw = PyDict::default();
                self.dispatch_dict_container_spec(receiver, spec, pos, &kw, false)
            }
            DirectContainerRoute::Set(spec) => {
                let kw = PyDict::default();
                self.dispatch_set_container_spec(receiver, spec, pos.into_vec(), &kw)
            }
            DirectContainerRoute::Str(DirectStrMethod::Format) => {
                let template = receiver
                    .as_str()
                    .ok_or_else(|| PyError::runtime("internal: expected str".to_string()))?;
                self.format_str_template(template, &pos, &[])
            }
            DirectContainerRoute::Str(method) => self.call_str_method(method.name(), receiver, pos),
            DirectContainerRoute::Len(_) => {
                self.dispatch_builtin_protocol_dunder("__len__", receiver, pos.into_vec())
            }
        }
    }

    /// Allocation-free zero-argument form of [`Self::call_direct_container_method`]
    /// for hot non-reentrant container methods (`__len__()`, `str.upper()`,
    /// `str.lower()`, `str.strip()`, `str.split()`, `str.rsplit()`, `list.pop()`,
    /// #3634, #3678, #3829, #4162). Returns `Ok(None)` when the handle has no
    /// 0-arg fast body or needs slow-path error reporting.
    #[inline]
    pub(crate) fn try_call_direct_container_method_0arg(
        handle: DirectContainerMethod,
        receiver: &Value,
    ) -> Result<Option<Value>> {
        match handle.route {
            DirectContainerRoute::Len(kind) => Ok(kind.try_len(receiver)),
            DirectContainerRoute::Str(DirectStrMethod::Upper) => {
                Ok(Some(str_upper_exact(receiver)))
            }
            DirectContainerRoute::Str(DirectStrMethod::Lower) => {
                Ok(Some(str_lower_exact(receiver)))
            }
            DirectContainerRoute::Str(DirectStrMethod::Strip) => {
                Ok(Some(str_strip_whitespace_exact(receiver)))
            }
            DirectContainerRoute::Str(DirectStrMethod::Split) => {
                Ok(Some(pyrust_builtins::string::split_0arg(receiver)))
            }
            DirectContainerRoute::Str(DirectStrMethod::RSplit) => {
                Ok(Some(pyrust_builtins::string::rsplit_0arg(receiver)))
            }
            DirectContainerRoute::List(spec)
                if matches!(spec.method(), pyrust_builtins::list::Method::Pop) =>
            {
                Ok(receiver.list_with_mut(|items| items.pop()).flatten())
            }
            _ => Ok(None),
        }
    }

    /// Single-dispatch allocation-free 1-arg form of
    /// [`Self::call_direct_container_method`] for hot non-reentrant container
    /// methods (`list.append(x)`, `dict.get(k)`, `set.add(int | str)`,
    /// `str.join(list | tuple)`, `str.split(sep)`, `str.rsplit(sep)`,
    /// `str.strip(chars)`, `str.startswith(p)`, `str.endswith(s)`,
    /// `str.find(sub)`).
    #[inline(always)]
    pub(crate) fn try_call_direct_container_method_1arg_direct(
        handle: DirectContainerMethod,
        receiver: &Value,
        arg: &Value,
    ) -> Result<Option<Value>> {
        match handle.route {
            DirectContainerRoute::List(spec)
                if matches!(spec.method(), pyrust_builtins::list::Method::Append) =>
            {
                Ok(receiver
                    .list_with_mut(|items| items.push(arg.clone()))
                    .map(|()| Value::none()))
            }
            DirectContainerRoute::Dict(spec)
                if matches!(spec.method(), pyrust_builtins::dict::Method::Get) =>
            {
                Ok(try_pure_dict_get(receiver, arg, None))
            }
            DirectContainerRoute::Set(spec)
                if matches!(spec.method(), pyrust_builtins::set::Method::Add) =>
            {
                // Check inline `int`, `str`, and `bool` fast lanes separately so
                // fat LTO constant-folds hash/drop glue per variant. A set
                // holding an Object key (`Decimal(1)`, user `__eq__`) takes
                // the general deduplicating path (#3714, #4379).
                if let Some(i) = arg.as_inline_int() {
                    return Ok(receiver
                        .set_add_unless_crossing(PyKey::Int(i))?
                        .is_none()
                        .then(Value::none));
                }
                if arg.is_str() {
                    return Ok(receiver
                        .set_add_unless_crossing(PyKey::Str(arg.clone_inline_fast()))?
                        .is_none()
                        .then(Value::none));
                }
                if arg.is_bool() {
                    return Ok(receiver
                        .set_add_unless_crossing(PyKey::Bool(arg.as_bool()))?
                        .is_none()
                        .then(Value::none));
                }
                Ok(None)
            }
            DirectContainerRoute::Str(DirectStrMethod::Join) => {
                pyrust_builtins::string::try_join_exact_seq(receiver, arg)
            }
            DirectContainerRoute::Str(DirectStrMethod::Split) => {
                pyrust_builtins::string::try_split_1arg(receiver, arg)
            }
            DirectContainerRoute::Str(DirectStrMethod::RSplit) => {
                pyrust_builtins::string::try_rsplit_1arg(receiver, arg)
            }
            DirectContainerRoute::Str(DirectStrMethod::Strip) => {
                Ok(try_str_strip_1arg(receiver, arg))
            }
            DirectContainerRoute::Str(DirectStrMethod::StartsWith) => {
                Ok(try_str_affix_1arg(receiver, arg, true))
            }
            DirectContainerRoute::Str(DirectStrMethod::EndsWith) => {
                Ok(try_str_affix_1arg(receiver, arg, false))
            }
            DirectContainerRoute::Str(DirectStrMethod::Find) => {
                Ok(try_str_find_1arg(receiver, arg))
            }
            _ => Ok(None),
        }
    }

    /// Allocation-free borrowed two-argument form of
    /// [`Self::call_direct_container_method`] for `dict.get(key, default)`
    /// and `str.replace(old, new)`.
    #[inline(always)]
    pub(crate) fn try_call_direct_container_method_2arg_ref(
        handle: DirectContainerMethod,
        receiver: &Value,
        arg0: &Value,
        arg1: &Value,
    ) -> Result<Option<Value>> {
        match handle.route {
            DirectContainerRoute::Dict(spec)
                if matches!(spec.method(), pyrust_builtins::dict::Method::Get) =>
            {
                Ok(try_pure_dict_get(receiver, arg0, Some(arg1)))
            }
            DirectContainerRoute::Str(DirectStrMethod::Replace) => {
                Ok(try_str_replace_2arg(receiver, arg0, arg1))
            }
            _ => Ok(None),
        }
    }

    /// Single-borrow non-reentrant dispatch for cached `collections.deque`
    /// methods while the caller already holds `inst: &PyInstance` from cache
    /// validation (#4200).
    ///
    /// Never runs Python code and never drops evicted/rejected `Value`s while
    /// `inst` is borrowed; callers must drop `deferred_drop` after releasing
    /// both `inst` and site-cache borrows.
    #[inline(always)]
    pub(crate) fn try_call_direct_native_method_borrowed(
        handle: DirectNativeMethod,
        inst: &pyrust_core::PyInstance,
        args: &[Value],
    ) -> DirectBorrowedNativeOutcome {
        match handle.fast {
            DirectNativeFast::Deque(op) => match (op, args) {
                (DirectDequeOp::Append, [arg]) if !arg.is_unset() => {
                    match pyrust_builtins::deque_storage::try_push_end(inst, arg.clone(), false) {
                        Ok(evicted) => DirectBorrowedNativeOutcome::Done {
                            result: Ok(Value::none()),
                            deferred_drop: evicted,
                        },
                        Err(val) => DirectBorrowedNativeOutcome::NotHandled {
                            deferred_drop: Some(val),
                        },
                    }
                }
                (DirectDequeOp::AppendLeft, [arg]) if !arg.is_unset() => {
                    match pyrust_builtins::deque_storage::try_push_end(inst, arg.clone(), true) {
                        Ok(evicted) => DirectBorrowedNativeOutcome::Done {
                            result: Ok(Value::none()),
                            deferred_drop: evicted,
                        },
                        Err(val) => DirectBorrowedNativeOutcome::NotHandled {
                            deferred_drop: Some(val),
                        },
                    }
                }
                (DirectDequeOp::Pop, []) => {
                    match pyrust_builtins::deque_storage::try_pop_end(inst, false) {
                        Some(Ok(value)) => DirectBorrowedNativeOutcome::Done {
                            result: Ok(value),
                            deferred_drop: None,
                        },
                        Some(Err(())) => DirectBorrowedNativeOutcome::Done {
                            result: Err(empty_deque_pop_error()),
                            deferred_drop: None,
                        },
                        None => DirectBorrowedNativeOutcome::NotHandled {
                            deferred_drop: None,
                        },
                    }
                }
                (DirectDequeOp::PopLeft, []) => {
                    match pyrust_builtins::deque_storage::try_pop_end(inst, true) {
                        Some(Ok(value)) => DirectBorrowedNativeOutcome::Done {
                            result: Ok(value),
                            deferred_drop: None,
                        },
                        Some(Err(())) => DirectBorrowedNativeOutcome::Done {
                            result: Err(empty_deque_pop_error()),
                            deferred_drop: None,
                        },
                        None => DirectBorrowedNativeOutcome::NotHandled {
                            deferred_drop: None,
                        },
                    }
                }
                _ => DirectBorrowedNativeOutcome::NotHandled {
                    deferred_drop: None,
                },
            },
            DirectNativeFast::Fn(_) | DirectNativeFast::None => {
                DirectBorrowedNativeOutcome::NotHandled {
                    deferred_drop: None,
                }
            }
        }
    }

    /// Register-window fast dispatch for cached native-class methods installed
    /// via [`DirectNativeMethod::install_fast_method`] (e.g. `re.Match.*`,
    /// `io.StringIO.*`) after any `&PyInstance` borrow has ended (#4162, #4200).
    #[inline(always)]
    pub(crate) fn try_call_direct_native_fn_fast(
        &mut self,
        handle: DirectNativeMethod,
        receiver: &Value,
        args: &[Value],
    ) -> Result<Option<Value>> {
        match handle.fast {
            DirectNativeFast::Fn(fast_fn) => {
                if args.iter().any(Value::is_unset) {
                    return Ok(None);
                }
                fast_fn(self, receiver, args)
            }
            DirectNativeFast::Deque(_) | DirectNativeFast::None => Ok(None),
        }
    }

    /// Execute a cached 0-arg native-class instance method with stack-staged
    /// `[ExpandedCallArg; 1]` (zero `SmallVec` and zero `invoke_arg_buf` churn).
    #[inline]
    pub(crate) fn call_direct_native_method_0arg(
        &mut self,
        handle: DirectNativeMethod,
        receiver: Value,
    ) -> Result<Value> {
        let stack_args = [ExpandedCallArg {
            name: None,
            value: receiver,
        }];
        (handle.dispatch)(self, &stack_args)
    }

    /// Execute a cached 1-arg native-class instance method (`p.search(s)`,
    /// `arr.append(x)`, …) with stack-staged `[ExpandedCallArg; 2]` (zero
    /// `SmallVec` and zero `invoke_arg_buf` take/clear/restore churn, #4162).
    #[inline]
    pub(crate) fn call_direct_native_method_1arg(
        &mut self,
        handle: DirectNativeMethod,
        receiver: Value,
        arg: Value,
    ) -> Result<Value> {
        let stack_args = [
            ExpandedCallArg {
                name: None,
                value: receiver,
            },
            ExpandedCallArg {
                name: None,
                value: arg,
            },
        ];
        (handle.dispatch)(self, &stack_args)
    }

    /// Execute a cached native-class instance method: `receiver` followed by
    /// the positional `args`, exactly as `invoke_class_method` would pass them
    /// to the registry entry. Stages 0-arg and 1-arg calls on the stack to
    /// avoid `self.cold.invoke_arg_buf` take/put churn (#4141, #4162).
    pub(crate) fn call_direct_native_method(
        &mut self,
        handle: DirectNativeMethod,
        receiver: Value,
        args: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
        if args.is_empty() {
            return self.call_direct_native_method_0arg(handle, receiver);
        }
        let mut combined = std::mem::take(&mut self.cold.invoke_arg_buf);
        combined.clear();
        combined.push(ExpandedCallArg {
            name: None,
            value: receiver,
        });
        combined.extend(
            args.into_iter()
                .map(|value| ExpandedCallArg { name: None, value }),
        );
        let result = (handle.dispatch)(self, &combined);
        combined.clear();
        self.cold.invoke_arg_buf = combined;
        result
    }

    /// Out-of-line fast dispatch for bound exact-`str` methods so the main
    /// `try_call_direct_bound_method_fast_op` jump table stays compact and
    /// register-lean for `list.append`, `dict.get`, `set.add`, `deque.*`, and
    /// `__len__` (#4162).
    #[inline(never)]
    fn try_call_direct_bound_str_fast_op(
        handle: DirectBoundMethod,
        receiver: &Value,
        args: &[Value],
    ) -> Result<Option<Value>> {
        match handle {
            DirectBoundMethod::StrUpper => {
                if args.is_empty() {
                    return Ok(Some(str_upper_exact(receiver)));
                }
                Ok(None)
            }
            DirectBoundMethod::StrLower => {
                if args.is_empty() {
                    return Ok(Some(str_lower_exact(receiver)));
                }
                Ok(None)
            }
            DirectBoundMethod::StrStrip => match args {
                [] => Ok(Some(str_strip_whitespace_exact(receiver))),
                [arg] if !arg.is_unset() => Ok(try_str_strip_1arg(receiver, arg)),
                _ => Ok(None),
            },
            DirectBoundMethod::StrSplit => match args {
                [] => Ok(Some(pyrust_builtins::string::split_0arg(receiver))),
                [arg] if !arg.is_unset() => pyrust_builtins::string::try_split_1arg(receiver, arg),
                _ => Ok(None),
            },
            DirectBoundMethod::StrRSplit => match args {
                [] => Ok(Some(pyrust_builtins::string::rsplit_0arg(receiver))),
                [arg] if !arg.is_unset() => pyrust_builtins::string::try_rsplit_1arg(receiver, arg),
                _ => Ok(None),
            },
            DirectBoundMethod::StrJoin => {
                if let [arg] = args
                    && !arg.is_unset()
                {
                    return pyrust_builtins::string::try_join_exact_seq(receiver, arg);
                }
                Ok(None)
            }
            DirectBoundMethod::StrStartsWith => {
                if let [arg] = args
                    && !arg.is_unset()
                {
                    return Ok(try_str_affix_1arg(receiver, arg, true));
                }
                Ok(None)
            }
            DirectBoundMethod::StrEndsWith => {
                if let [arg] = args
                    && !arg.is_unset()
                {
                    return Ok(try_str_affix_1arg(receiver, arg, false));
                }
                Ok(None)
            }
            DirectBoundMethod::StrReplace => {
                if let [arg0, arg1] = args
                    && !arg0.is_unset()
                    && !arg1.is_unset()
                {
                    return Ok(try_str_replace_2arg(receiver, arg0, arg1));
                }
                Ok(None)
            }
            DirectBoundMethod::StrFind => {
                if let [arg] = args
                    && !arg.is_unset()
                {
                    return Ok(try_str_find_1arg(receiver, arg));
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Single flat jump-table switch over [`DirectBoundMethod`] (#4162).
    #[inline(always)]
    fn try_call_direct_bound_method_fast_op(
        handle: DirectBoundMethod,
        receiver: &Value,
        args: &[Value],
    ) -> Result<Option<Value>> {
        match handle {
            DirectBoundMethod::ListAppend => {
                if let [arg] = args
                    && !arg.is_unset()
                    && receiver
                        .list_with_mut(|items| items.push(arg.clone()))
                        .is_some()
                {
                    return Ok(Some(Value::none()));
                }
                Ok(None)
            }
            DirectBoundMethod::DictGet => match args {
                [key] if !key.is_unset() => Ok(try_pure_dict_get(receiver, key, None)),
                [key, default] if !key.is_unset() && !default.is_unset() => {
                    Ok(try_pure_dict_get(receiver, key, Some(default)))
                }
                _ => Ok(None),
            },
            DirectBoundMethod::SetAdd => {
                if let [arg] = args
                    && !arg.is_unset()
                {
                    if let Some(i) = arg.as_inline_int() {
                        return Ok(receiver
                            .set_add_unless_crossing(PyKey::Int(i))?
                            .is_none()
                            .then(Value::none));
                    }
                    if arg.is_str() {
                        return Ok(receiver
                            .set_add_unless_crossing(PyKey::Str(arg.clone_inline_fast()))?
                            .is_none()
                            .then(Value::none));
                    }
                    if arg.is_bool() {
                        return Ok(receiver
                            .set_add_unless_crossing(PyKey::Bool(arg.as_bool()))?
                            .is_none()
                            .then(Value::none));
                    }
                }
                Ok(None)
            }
            DirectBoundMethod::DequeAppend => {
                if let [arg] = args
                    && !arg.is_unset()
                {
                    return Ok(Self::try_call_direct_deque_push(receiver, arg, false));
                }
                Ok(None)
            }
            DirectBoundMethod::DequeAppendLeft => {
                if let [arg] = args
                    && !arg.is_unset()
                {
                    return Ok(Self::try_call_direct_deque_push(receiver, arg, true));
                }
                Ok(None)
            }
            DirectBoundMethod::ListPop => {
                if args.is_empty() {
                    return Ok(receiver.list_with_mut(|items| items.pop()).flatten());
                }
                Ok(None)
            }
            DirectBoundMethod::DequePop => {
                if args.is_empty() {
                    return Self::try_call_direct_deque_pop(receiver, false);
                }
                Ok(None)
            }
            DirectBoundMethod::DequePopLeft => {
                if args.is_empty() {
                    return Self::try_call_direct_deque_pop(receiver, true);
                }
                Ok(None)
            }
            DirectBoundMethod::LenList => {
                if args.is_empty()
                    && let Some(len) = receiver.list_len()
                {
                    return Ok(Some(Value::int(len as i64)));
                }
                Ok(None)
            }
            DirectBoundMethod::LenTuple => {
                if args.is_empty()
                    && let Some(items) = receiver.as_tuple()
                {
                    return Ok(Some(Value::int(items.len() as i64)));
                }
                Ok(None)
            }
            DirectBoundMethod::LenDict => {
                if args.is_empty()
                    && let Some(len) = receiver.dict_len()
                {
                    return Ok(Some(Value::int(len as i64)));
                }
                Ok(None)
            }
            DirectBoundMethod::LenSet => {
                if args.is_empty()
                    && let Some(len) = receiver.set_len()
                {
                    return Ok(Some(Value::int(len as i64)));
                }
                Ok(None)
            }
            DirectBoundMethod::LenStr => {
                if args.is_empty() && receiver.is_str() {
                    return Ok(Some(Value::int(receiver.str_codepoint_len() as i64)));
                }
                Ok(None)
            }
            DirectBoundMethod::LenBytes => {
                if args.is_empty()
                    && let Some(bytes) = receiver.as_bytes()
                {
                    return Ok(Some(Value::int(bytes.len() as i64)));
                }
                Ok(None)
            }
            DirectBoundMethod::LenRange => {
                if args.is_empty()
                    && let Some((start, stop, step)) = receiver.as_range()
                {
                    return Ok(i64::try_from(crate::value::range_len(start, stop, step))
                        .ok()
                        .map(Value::int));
                }
                Ok(None)
            }
            DirectBoundMethod::LenDeque => {
                if args.is_empty()
                    && let Some(inst) = receiver.as_py_instance_rc()
                {
                    return Ok(
                        pyrust_builtins::deque_storage::try_instance_len(&inst.borrow())
                            .map(|len| Value::int(len as i64)),
                    );
                }
                Ok(None)
            }
            DirectBoundMethod::StrUpper
            | DirectBoundMethod::StrLower
            | DirectBoundMethod::StrStrip
            | DirectBoundMethod::StrSplit
            | DirectBoundMethod::StrRSplit
            | DirectBoundMethod::StrJoin
            | DirectBoundMethod::StrStartsWith
            | DirectBoundMethod::StrEndsWith
            | DirectBoundMethod::StrReplace
            | DirectBoundMethod::StrFind => {
                Self::try_call_direct_bound_str_fast_op(handle, receiver, args)
            }
            DirectBoundMethod::ColdContainer(_)
            | DirectBoundMethod::Native
            | DirectBoundMethod::GenSend => Ok(None),
        }
    }

    /// Single-borrow fast dispatch for hot non-reentrant bound built-in
    /// methods at `Insn::Call` (`list.append`, `list.pop`, `dict.get`,
    /// `set.add`, `str.split`/`rsplit`/`join`, `xs.__len__`, `deque.append`/
    /// `appendleft`/`pop`/`popleft`, #3678, #4162).
    #[inline(always)]
    pub(crate) fn try_call_direct_bound_method_fast(
        handle: DirectBoundMethod,
        function: &Value,
        args: &[Value],
    ) -> Result<Option<Value>> {
        match pyrust_builtins::bound_method::with_bound_receiver(function, |receiver| {
            Self::try_call_direct_bound_method_fast_op(handle, receiver, args)
        }) {
            Some(result) => result,
            None => Ok(None),
        }
    }

    /// Zero-`TypeId` single-borrow form of [`Self::try_call_direct_bound_method_fast`]
    /// operating directly on a `BuiltinState` cell already proved to hold
    /// `BoundMethodState` (#4141, #4162).
    ///
    /// # Safety
    /// Caller must guarantee (via a verified weak `BoundMethodState` cache
    /// identity or `is_bound_method_ops`) that `state` holds `BoundMethodState`.
    #[inline(always)]
    pub(crate) unsafe fn try_call_direct_bound_method_fast_state_verified(
        handle: DirectBoundMethod,
        state: &std::cell::RefCell<Box<dyn std::any::Any>>,
        args: &[Value],
    ) -> Result<Option<Value>> {
        if matches!(
            handle,
            DirectBoundMethod::ColdContainer(_)
                | DirectBoundMethod::Native
                | DirectBoundMethod::GenSend
        ) {
            return Ok(None);
        }
        // SAFETY: Caller guarantees `state` holds `BoundMethodState`.
        unsafe {
            pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| {
                Self::try_call_direct_bound_method_fast_op(handle, &bound.receiver, args)
            })
        }
    }

    /// Out-of-line 0-arg secondary handler for `Len*` and exact-`str` bound
    /// methods so `try_call_direct_bound_method_fast_0arg_state_verified` stays
    /// compact and register-lean for `deque.pop`/`popleft` and `list.pop`
    /// (#4243).
    #[inline(never)]
    fn try_call_direct_bound_method_fast_0arg_other(
        handle: DirectBoundMethod,
        receiver: &Value,
    ) -> Result<Option<Value>> {
        if matches!(
            handle,
            DirectBoundMethod::ListAppend
                | DirectBoundMethod::DictGet
                | DirectBoundMethod::SetAdd
                | DirectBoundMethod::DequeAppend
                | DirectBoundMethod::DequeAppendLeft
                | DirectBoundMethod::StrJoin
                | DirectBoundMethod::StrStartsWith
                | DirectBoundMethod::StrEndsWith
                | DirectBoundMethod::StrReplace
                | DirectBoundMethod::StrFind
                | DirectBoundMethod::ColdContainer(_)
                | DirectBoundMethod::Native
                | DirectBoundMethod::GenSend
        ) {
            return Ok(None);
        }
        Self::try_call_direct_bound_method_fast_op(handle, receiver, &[])
    }

    /// Lean 0-arg bound-method fast lane operating on a verified
    /// `BoundMethodState` cell under a single `RefCell` borrow without
    /// `&[Value]` slice staging or a full 25-arm jump table (#4243).
    ///
    /// # Safety
    /// Caller must guarantee (via a verified weak `BoundMethodState` cache
    /// identity or `is_bound_method_ops`) that `state` holds `BoundMethodState`.
    #[inline(always)]
    pub(crate) unsafe fn try_call_direct_bound_method_fast_0arg_state_verified(
        handle: DirectBoundMethod,
        state: &std::cell::RefCell<Box<dyn std::any::Any>>,
    ) -> Result<Option<Value>> {
        // SAFETY: Caller guarantees `state` holds `BoundMethodState`.
        unsafe {
            pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| match handle {
                DirectBoundMethod::DequePop => {
                    Self::try_call_direct_deque_pop(&bound.receiver, false)
                }
                DirectBoundMethod::DequePopLeft => {
                    Self::try_call_direct_deque_pop(&bound.receiver, true)
                }
                DirectBoundMethod::ListPop => {
                    Ok(bound.receiver.list_with_mut(|items| items.pop()).flatten())
                }
                _ => Self::try_call_direct_bound_method_fast_0arg_other(handle, &bound.receiver),
            })
        }
    }

    /// Out-of-line 1-arg secondary handler for `dict.get`, `deque.appendleft`,
    /// and exact-`str` bound methods so
    /// `try_call_direct_bound_method_fast_1arg_state_verified` stays compact
    /// and register-lean for `list.append`, `deque.append`, and `set.add`
    /// (#4243, #4379). Returns `Value::unset()` on miss so `Result<Value>`
    /// stays `16 B` in registers.
    #[inline(never)]
    fn try_call_direct_bound_method_fast_1arg_other(
        handle: DirectBoundMethod,
        receiver: &Value,
        arg: &Value,
    ) -> Result<Value> {
        let opt = match handle {
            DirectBoundMethod::DequeAppendLeft => {
                Self::try_call_direct_deque_push(receiver, arg, true)
            }
            DirectBoundMethod::DictGet => try_pure_dict_get(receiver, arg, None),
            DirectBoundMethod::StrStrip
            | DirectBoundMethod::StrSplit
            | DirectBoundMethod::StrRSplit
            | DirectBoundMethod::StrJoin
            | DirectBoundMethod::StrStartsWith
            | DirectBoundMethod::StrEndsWith
            | DirectBoundMethod::StrFind => Self::try_call_direct_bound_str_fast_op(
                handle,
                receiver,
                std::slice::from_ref(arg),
            )?,
            _ => None,
        };
        Ok(opt.unwrap_or_else(Value::unset))
    }

    /// Lean 1-arg bound-method fast lane operating on a verified
    /// `BoundMethodState` cell under a single `RefCell` borrow without
    /// `&[Value]` slice staging or a full 25-arm jump table (#4243, #4379).
    ///
    /// Returns `Value::unset()` on miss so `Result<Value>` fits in `16 B`
    /// (two machine registers, zero `sret` slot).
    ///
    /// # Safety
    /// Caller must guarantee (via a verified weak `BoundMethodState` cache
    /// identity or `is_bound_method_ops`) that `state` holds `BoundMethodState`,
    /// and `!arg.is_unset()`.
    #[inline(always)]
    pub(crate) unsafe fn try_call_direct_bound_method_fast_1arg_state_verified(
        handle: DirectBoundMethod,
        state: &std::cell::RefCell<Box<dyn std::any::Any>>,
        arg: &Value,
    ) -> Result<Value> {
        debug_assert!(!arg.is_unset());
        if matches!(handle, DirectBoundMethod::SetAdd) {
            if let Some(i) = arg.as_inline_int() {
                // SAFETY: Caller guarantees `state` holds `BoundMethodState`.
                let crossed = unsafe {
                    pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| {
                        bound.receiver.set_add_unless_crossing(PyKey::Int(i))
                    })
                }?;
                return Ok(if crossed.is_none() {
                    Value::none()
                } else {
                    Value::unset()
                });
            }
            if arg.is_str() {
                let s = arg.clone_inline_fast();
                // SAFETY: Caller guarantees `state` holds `BoundMethodState`.
                let crossed = unsafe {
                    pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| {
                        bound.receiver.set_add_unless_crossing(PyKey::Str(s))
                    })
                }?;
                return Ok(if crossed.is_none() {
                    Value::none()
                } else {
                    Value::unset()
                });
            }
            if arg.is_bool() {
                let b = arg.as_bool();
                // SAFETY: Caller guarantees `state` holds `BoundMethodState`.
                let crossed = unsafe {
                    pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| {
                        bound.receiver.set_add_unless_crossing(PyKey::Bool(b))
                    })
                }?;
                return Ok(if crossed.is_none() {
                    Value::none()
                } else {
                    Value::unset()
                });
            }
            return Ok(Value::unset());
        }
        // SAFETY: Caller guarantees `state` holds `BoundMethodState`.
        unsafe {
            pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| match handle {
                DirectBoundMethod::ListAppend => Ok(bound
                    .receiver
                    .list_with_mut(|items| items.push(arg.clone()))
                    .map_or_else(Value::unset, |()| Value::none())),
                DirectBoundMethod::DequeAppend => {
                    Ok(
                        Self::try_call_direct_deque_push(&bound.receiver, arg, false)
                            .unwrap_or_else(Value::unset),
                    )
                }
                _ => {
                    Self::try_call_direct_bound_method_fast_1arg_other(handle, &bound.receiver, arg)
                }
            })
        }
    }

    /// Zero-`TypeId`, zero-receiver-clone invocation of a register-window
    /// [`DirectNativeMethodFastFn`] on a verified `BoundMethodState` cell
    /// (#4200).
    ///
    /// # Safety
    /// Caller must guarantee (via a verified weak `BoundMethodState` cache
    /// identity or `is_bound_method_ops`) that `state` holds `BoundMethodState`.
    #[inline(always)]
    pub(crate) unsafe fn call_bound_native_fast_state_verified(
        &mut self,
        fast_fn: DirectNativeMethodFastFn,
        state: &std::cell::RefCell<Box<dyn std::any::Any>>,
        args: &[Value],
    ) -> Result<Option<Value>> {
        // SAFETY: Caller guarantees `state` holds `BoundMethodState`, and
        // `fast_fn` obeys the non-reentrant register-window contract.
        unsafe {
            pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| {
                fast_fn(self, &bound.receiver, args)
            })
        }
    }

    /// Clone the bound receiver out of a verified `BoundMethodState` cell and
    /// immediately release the `RefCell` borrow (#4200).
    ///
    /// # Safety
    /// Caller must guarantee (via a verified weak `BoundMethodState` cache
    /// identity or `is_bound_method_ops`) that `state` holds `BoundMethodState`.
    #[inline(always)]
    pub(crate) unsafe fn clone_bound_receiver_state_verified(
        state: &std::cell::RefCell<Box<dyn std::any::Any>>,
    ) -> Value {
        // SAFETY: Caller guarantees `state` holds `BoundMethodState`.
        unsafe {
            pyrust_builtins::bound_method::with_bound_state_unchecked(state, |bound| {
                bound.receiver.clone()
            })
        }
    }

    #[inline(always)]
    fn try_call_direct_deque_pop(receiver: &Value, left: bool) -> Result<Option<Value>> {
        let Some(inst_rc) = receiver.as_py_instance_rc() else {
            return Ok(None);
        };
        let popped = {
            let inst = inst_rc.borrow();
            pyrust_builtins::deque_storage::try_pop_end(&inst, left)
        };
        match popped {
            Some(Ok(value)) => Ok(Some(value)),
            Some(Err(())) => Err(empty_deque_pop_error()),
            None => Ok(None),
        }
    }

    #[inline(always)]
    fn try_call_direct_deque_push(receiver: &Value, arg: &Value, left: bool) -> Option<Value> {
        let inst_rc = receiver.as_py_instance_rc()?;
        let pushed = {
            let inst = inst_rc.borrow();
            pyrust_builtins::deque_storage::try_push_end(&inst, arg.clone(), left)
        };
        match pushed {
            Ok(evicted) => {
                drop(evicted);
                Some(Value::none())
            }
            Err(_) => None,
        }
    }

    /// General fallback for a cached bound built-in method when the call may
    /// re-enter Python or needs arity/overflow diagnostics. Drops the
    /// `BoundMethodState` borrow before running user code.
    pub(crate) fn call_direct_bound_method_slow(
        &mut self,
        handle: DirectBoundMethod,
        function: &Value,
        args: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
        if let Some(c) = handle.to_container() {
            let Some(receiver) = pyrust_builtins::bound_method::clone_bound_receiver(function)
            else {
                return self.call_direct_bound_method_generic(function, args);
            };
            return self.call_direct_container_method(c, receiver, args);
        }
        self.call_direct_bound_method_generic(function, args)
    }

    fn call_direct_bound_method_generic(
        &mut self,
        function: &Value,
        args: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
        let expanded: Vec<ExpandedCallArg> = args
            .into_iter()
            .map(|value| ExpandedCallArg { name: None, value })
            .collect();
        self.call_function_expanded(function.clone(), &expanded)
    }

    /// Guarded call of the bound method `function` through its native route
    /// (#4024).
    ///
    /// Equivalent to the generic call `call_function_expanded(function, args)`
    /// (`call_bound_method_dispatch` → `call_instance_bound_method` →
    /// `invoke_class_method`):
    /// - keyword arguments, and any call while `sys.settrace` /
    ///   `sys.setprofile` / `sys.monitoring` are armed, *are* that generic
    ///   call;
    /// - the receiver must still be an instance of the route's class with an
    ///   unchanged class stamp, so `lookup_class_attr` would return the same
    ///   value (a stale stamp on the same class is re-derived in place);
    /// - a route whose lookup declined a direct dispatch calls generically;
    /// - otherwise it calls the same registry entry with the same
    ///   `[receiver, *args]`: the vectorcall entry for in-range positional
    ///   arity (an out-of-range arity takes the generic path so arity errors
    ///   are produced there), else the expanded `dispatch`, which is the
    ///   generic path's own final call and reports its own errors.
    ///
    /// Returns `None`, having run nothing, when the receiver class or its
    /// lookup decision changed and the call site must re-resolve.
    pub(crate) fn call_direct_bound_native_method(
        &mut self,
        route: &DirectBoundNativeRoute,
        function: &Value,
        args: &[ExpandedCallArg],
    ) -> Option<Result<Value>> {
        if self.vm_hooks_flags & crate::interpreter::execution::VM_HOOK_FRAME_EVENTS != 0
            || args.iter().any(|arg| arg.name.is_some())
        {
            return Some(self.call_function_expanded(function.clone(), args));
        }
        let guard = pyrust_builtins::bound_method::with_bound_receiver(function, |receiver| {
            match route.guard(receiver) {
                NativeRouteGuard::Stale if route.refresh(receiver) => route.guard(receiver),
                guard => guard,
            }
        });
        let receiver = match guard {
            Some(NativeRouteGuard::Valid(receiver)) => receiver,
            Some(NativeRouteGuard::OtherClass | NativeRouteGuard::Stale) => return None,
            None => return Some(self.call_function_expanded(function.clone(), args)),
        };
        let Some(registration) = route.registration else {
            drop(receiver);
            return Some(self.call_function_expanded(function.clone(), args));
        };
        let argc = args.len() + 1;
        if let Some(fast) = registration.fast {
            if !(usize::from(registration.min_arity)..=usize::from(registration.max_arity))
                .contains(&argc)
            {
                drop(receiver);
                return Some(self.call_function_expanded(function.clone(), args));
            }
            let mut combined: smallvec::SmallVec<[Value; 5]> = smallvec::SmallVec::new();
            combined.push(receiver);
            combined.extend(args.iter().map(|arg| arg.value.clone()));
            return Some(fast(self, &combined));
        }
        // Same buffer discipline as `invoke_class_method`'s registry tail.
        let mut combined = std::mem::take(&mut self.cold.invoke_arg_buf);
        combined.clear();
        combined.push(ExpandedCallArg {
            name: None,
            value: receiver,
        });
        combined.extend(args.iter().map(|arg| ExpandedCallArg {
            name: None,
            value: arg.value.clone(),
        }));
        let result = (registration.dispatch)(self, &combined);
        combined.clear();
        self.cold.invoke_arg_buf = combined;
        Some(result)
    }

    /// Expanded-argument entry for `call_with_builtin_site_cache` (cold miss
    /// fill, `CallMemo` bypass, `LoadSuperMethod` generic tail, unit tests).
    pub(crate) fn call_direct_bound_method_expanded(
        &mut self,
        handle: DirectBoundMethod,
        function: Value,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        if args.iter().any(|arg| arg.name.is_some()) {
            return self.call_function_expanded(function, args);
        }
        let pos: smallvec::SmallVec<[Value; 4]> =
            args.iter().map(|arg| arg.value.clone()).collect();
        if let Some(result) = Self::try_call_direct_bound_method_fast(handle, &function, &pos)? {
            return Ok(result);
        }
        self.call_direct_bound_method_slow(handle, &function, pos)
    }
}

#[cfg(test)]
mod direct_str_method_site_tests {
    use super::{DirectContainerMethod, Interpreter, Value, ValueKind};
    use crate::bytecode::BuiltinMethodCacheEntry;

    #[test]
    fn direct_str_method_handles_resolve_and_stay_compact() {
        assert!(
            std::mem::size_of::<DirectContainerMethod>() <= 8,
            "DirectContainerMethod grew to {} B",
            std::mem::size_of::<DirectContainerMethod>()
        );
        let s = Value::string("hello");
        for name in [
            "upper",
            "lower",
            "strip",
            "split",
            "rsplit",
            "join",
            "startswith",
            "endswith",
            "replace",
            "find",
            "format",
        ] {
            let handle = DirectContainerMethod::resolve(&s, name)
                .unwrap_or_else(|| panic!("expected DirectContainerMethod for str.{name}"));
            assert_eq!(handle.method_name(), name);
            assert!(handle.receiver_matches(Some(&s)));
            assert!(!handle.receiver_matches(Some(&Value::bytes(b"hello".to_vec()))));
            assert!(!handle.receiver_matches(Some(&Value::int(0))));
            assert!(!handle.receiver_matches(None));
        }
        let len_handle = DirectContainerMethod::resolve(&s, "__len__")
            .expect("expected DirectContainerMethod for str.__len__");
        assert_eq!(len_handle.method_name(), "__len__");
        assert!(DirectContainerMethod::resolve(&s, "__repr__").is_none());
        assert!(DirectContainerMethod::resolve(&s, "no_such_method").is_none());
        assert!(DirectContainerMethod::resolve(&Value::bytes(b"hi".to_vec()), "upper").is_none());
        for container in [
            Value::list(vec![Value::int(1)]),
            Value::tuple(vec![Value::int(1)]),
            Value::dict(crate::value::PyDict::default()),
            Value::set(crate::value::PySet::default()),
            Value::string("hi"),
            Value::bytes(b"hi".to_vec()),
        ] {
            let h = DirectContainerMethod::resolve(&container, "__len__")
                .expect("exact builtin containers must resolve __len__");
            assert_eq!(h.method_name(), "__len__");
            assert!(h.receiver_matches(Some(&container)));
        }
    }

    #[test]
    fn hot_str_method_sites_stay_container_and_demote_on_polymorphism() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
class SubStr(str):
    def upper(self):
        return "override:" + str.upper(self)

def m_upper(s): return s.upper()
def m_lower(s): return s.lower()
def m_strip(s): return s.strip()
def m_split(s): return s.split()
def m_join(s, xs): return s.join(xs)
def m_startswith(s, p): return s.startswith(p)
def m_endswith(s, p): return s.endswith(p)
def m_replace(s, a, b): return s.replace(a, b)
def m_find(s, sub): return s.find(sub)
def m_format(s, x): return s.format(x)
def m_poly_sub(s): return s.upper()
def m_poly_bytes(s): return s.upper()

for _ in range(4):
    assert m_upper("abc") == "ABC"
    assert m_lower("ABC") == "abc"
    assert m_strip("  hi  ") == "hi"
    assert m_split("a b") == ["a", "b"]
    assert m_join("-", ["a", "b"]) == "a-b"
    assert m_startswith("hello", "he") is True
    assert m_endswith("hello", "lo") is True
    assert m_replace("aab", "a", "x") == "xxb"
    assert m_find("hello", "ll") == 2
    assert m_format("v={}", 7) == "v=7"

assert m_poly_sub("abc") == "ABC"
assert m_poly_sub("abc") == "ABC"
assert m_poly_sub(SubStr("abc")) == "override:ABC"

assert m_poly_bytes("abc") == "ABC"
assert m_poly_bytes(b"abc") == b"ABC"
"#,
                None,
                None,
            )
            .expect("str method site cache probe script must execute");

        let entry_at = |name: &str, interp: &mut Interpreter| {
            let func = interp
                .lookup_name(name)
                .expect("lookup succeeds")
                .unwrap_or_else(|| panic!("{name} must be defined"));
            let ValueKind::UserFunction(f) = func.kind() else {
                panic!("{name} must be a UserFunction");
            };
            let code = f
                .precompiled_code
                .as_deref()
                .and_then(|any| any.downcast_ref::<crate::bytecode::FnCode>())
                .expect("FnCode");
            let pc = code
                .insns
                .iter()
                .position(|insn| matches!(insn, crate::bytecode::Insn::CallMethod { .. }))
                .expect("CallMethod site");
            code.builtin_method_cache.borrow().get(pc).cloned()
        };

        for fn_name in [
            "m_upper",
            "m_lower",
            "m_strip",
            "m_split",
            "m_join",
            "m_startswith",
            "m_endswith",
            "m_replace",
            "m_find",
            "m_format",
        ] {
            assert!(
                matches!(
                    entry_at(fn_name, &mut interp),
                    Some(BuiltinMethodCacheEntry::Container(_))
                ),
                "{fn_name} should stay cached as Container, got {:?}",
                entry_at(fn_name, &mut interp)
            );
        }

        for poly_fn in ["m_poly_sub", "m_poly_bytes"] {
            assert!(
                matches!(
                    entry_at(poly_fn, &mut interp),
                    Some(BuiltinMethodCacheEntry::Megamorphic)
                ),
                "{poly_fn} should demote to Megamorphic after second receiver shape"
            );
        }
    }
}

#[cfg(test)]
mod direct_bound_native_route_tests {
    use super::{Interpreter, Value, ValueKind};
    use crate::interpreter::CallBuiltinCacheEntry;

    /// The bound-method handle cached at the first plain `Call` site of the
    /// module-level function `fn_name`: `Some(Some(true))` for a dispatching
    /// native route, `Some(Some(false))` for a declined one, `Some(None)` for
    /// another bound route, `None` when the site holds no bound entry.
    fn call_site_route(interp: &mut Interpreter, fn_name: &str) -> Option<Option<bool>> {
        let func = interp
            .lookup_name(fn_name)
            .expect("lookup succeeds")
            .unwrap_or_else(|| panic!("{fn_name} must be defined"));
        let ValueKind::UserFunction(f) = func.kind() else {
            panic!("{fn_name} must be a UserFunction");
        };
        let code = f
            .precompiled_code
            .as_deref()
            .and_then(|any| any.downcast_ref::<crate::bytecode::FnCode>())
            .expect("FnCode");
        let pc = code
            .insns
            .iter()
            .position(|insn| {
                matches!(
                    insn,
                    crate::bytecode::Insn::Call(..) | crate::bytecode::Insn::CallReg { .. }
                )
            })
            .expect("plain Call site");
        match code.call_builtin_cache.borrow().get(pc) {
            Some(CallBuiltinCacheEntry::BoundMethod(entry)) => {
                let route = entry.native.as_ref().map(|route| route.dispatches());
                // The native route and its handle marker are stored together.
                assert_eq!(
                    route.is_some(),
                    matches!(entry.handle, super::DirectBoundMethod::Native)
                );
                Some(route)
            }
            _ => None,
        }
    }

    fn run(interp: &mut Interpreter, source: &str) {
        interp
            .exec_source(source, None, None)
            .unwrap_or_else(|err| panic!("probe script must execute: {err}"));
    }

    #[test]
    fn native_bound_methods_resolve_guarded_routes() {
        // The native route lives in the cache entry, not in the handle.
        assert!(
            std::mem::size_of::<super::DirectBoundMethod>() <= 8,
            "DirectBoundMethod grew to {} B",
            std::mem::size_of::<super::DirectBoundMethod>()
        );
        let mut interp = Interpreter::default();
        run(
            &mut interp,
            r#"
import io, array, re, collections

def call0(m):
    return m()

def call1(m, x):
    return m(x)

def call_search(m, s):
    return m(s)

def call_extend(m, xs):
    return m(xs)

def call_declined(m, x):
    return m(x)

class L(list):
    pass

sio = io.StringIO("a\nb\nc\nd\n")
lines = [call0(sio.readline) for _ in range(3)]
arr = array.array("i")
for idx in range(3):
    call1(arr.append, idx)
pat = re.compile(r"\d+")
spans = [call_search(pat.search, s).span() for s in ("a1", "bb22")]
dq = collections.deque()
for idx in range(2):
    call_extend(dq.extend, [idx, idx])
lst = L()
for idx in range(3):
    call_declined(lst.append, idx)
assert lines == ["a\n", "b\n", "c\n"], lines
assert arr.tolist() == [0, 1, 2], arr
assert spans == [(1, 2), (2, 4)], spans
assert list(dq) == [0, 0, 1, 1], dq
assert list(lst) == [0, 1, 2], lst
"#,
        );
        for fn_name in ["call0", "call1", "call_search", "call_extend"] {
            assert_eq!(
                call_site_route(&mut interp, fn_name),
                Some(Some(true)),
                "{fn_name} must cache a dispatching native route"
            );
        }
        // `list.append` on a list subclass keeps its backing-value dispatch:
        // the site caches a declined route that calls generically.
        assert_eq!(
            call_site_route(&mut interp, "call_declined"),
            Some(Some(false))
        );
    }

    #[test]
    fn native_route_preserves_call_time_reresolution() {
        let mut interp = Interpreter::default();
        run(
            &mut interp,
            r#"
import io

def call0(m):
    return m()

class S(io.StringIO):
    pass

class Other(io.StringIO):
    pass

class Override(io.StringIO):
    def readline(self, *args):
        return "override"

s = S("x\ny\nz\nw\n")
m = s.readline
patched = [call0(m), call0(m)]
S.readline = lambda self: "patched"
patched.append(call0(m))
del S.readline
patched.append(call0(m))

t = S("1\n2\n3\n4\n5\n")
mt = t.readline
swapped = [call0(mt)]
t.__class__ = Other
swapped.append(call0(mt))
t.__class__ = Override
swapped.append(call0(mt))
t.__class__ = S
swapped.append(call0(mt))

u = S("u1\nu2\nu3\n")
mu = u.readline
restamped = [call0(mu)]
S.unrelated = 1
restamped.append(call0(mu))
del S.unrelated
restamped.append(call0(mu))

# PyRust re-resolves a stored bound built-in method on the receiver's
# current class at every call; the cached route must keep that behaviour
# exactly (a patched override wins, the native method returns once the
# override is deleted, and a `__class__` swap follows the new class).
assert patched == ["x\n", "y\n", "patched", "z\n"], patched
assert swapped == ["1\n", "2\n", "override", "3\n"], swapped
assert restamped == ["u1\n", "u2\n", "u3\n"], restamped
"#,
        );
        // The site ends on a dispatching native route again.
        assert_eq!(call_site_route(&mut interp, "call0"), Some(Some(true)));
    }

    /// Every outcome (result, or exception type and exact message) of a bound
    /// native method called at a cached `Call` site equals the uncached
    /// `m(*args)` call, on the site-filling call and on the cached hit,
    /// including arities and argument types whose wording differs from
    /// CPython today.
    #[test]
    fn native_route_outcomes_match_uncached_call() {
        let mut interp = Interpreter::default();
        run(
            &mut interp,
            r#"
import io, array, re, collections

def call0(m):
    return m()

def call1(m, a):
    return m(a)

def call2(m, a, b):
    return m(a, b)

def call3(m, a, b, c):
    return m(a, b, c)

def call4(m, a, b, c, d):
    return m(a, b, c, d)

SITES = [call0, call1, call2, call3, call4]

def outcome(thunk):
    try:
        return ("ok", repr(thunk()))
    except BaseException as exc:
        return ("err", type(exc).__name__, str(exc))

factories = {
    "readline": lambda: io.StringIO("abc\ndef\n").readline,
    "tell": lambda: io.StringIO("abc").tell,
    "append": lambda: array.array("i").append,
    "search": lambda: re.compile(r"\d+").search,
    "rotate": lambda: collections.deque([1, 2, 3]).rotate,
    "write": lambda: io.StringIO().write,
    "seek": lambda: io.StringIO("abc").seek,
}
cases = [
    ("readline", ()), ("readline", (1,)), ("readline", ("x",)),
    ("readline", (1, 2)), ("readline", (1, 2, 3)),
    ("tell", ()), ("tell", (1,)), ("tell", (1, 2)),
    ("append", ()), ("append", (1,)), ("append", ("x",)),
    ("append", (2**40,)), ("append", (1, 2)),
    ("search", ()), ("search", ("a12",)), ("search", (12,)),
    ("search", ("a12", 2)), ("search", ("a12", 0, 10)),
    ("search", ("a12", 0, 10, 5)),
    ("rotate", ()), ("rotate", ("x",)), ("rotate", (1, 2)),
    ("write", ()), ("write", (5,)), ("write", ("s", "t")),
    ("seek", ()), ("seek", (1,)), ("seek", (1, 0)), ("seek", (1, 0, 0)),
]
mismatches = []
for name, args in cases:
    expected = outcome(lambda: factories[name]()(*args))
    # The first call fills the site, the second hits the cached route.
    for attempt in range(2):
        m = factories[name]()
        got = outcome(lambda: SITES[len(args)](m, *args))
        if got != expected:
            mismatches.append((name, args, attempt, got, expected))
assert not mismatches, mismatches
"#,
        );
        for fn_name in ["call0", "call1", "call2", "call3", "call4"] {
            assert_eq!(
                call_site_route(&mut interp, fn_name),
                Some(Some(true)),
                "{fn_name} must end on a dispatching native route"
            );
        }
    }

    #[test]
    fn native_route_handle_matches_same_class_only() {
        let mut interp = Interpreter::default();
        run(
            &mut interp,
            r#"
import io

class A(io.StringIO):
    pass

a1 = A("p\n")
a2 = A("q\n")
b = io.StringIO("r\n")
m_a1 = a1.readline
m_a2 = a2.readline
m_a_tell = a1.tell
m_b = b.readline
"#,
        );
        let get = |interp: &mut Interpreter, name: &str| -> Value {
            interp
                .lookup_name(name)
                .expect("lookup succeeds")
                .unwrap_or_else(|| panic!("{name} must be defined"))
        };
        let m_a1 = get(&mut interp, "m_a1");
        let (handle, native) =
            super::DirectBoundMethod::resolve(&m_a1).expect("native route for A.readline");
        let native = native.expect("A.readline resolves a native route");
        assert!(native.dispatches());
        let native = Some(&*native);
        assert!(handle.matches_bound_method(&get(&mut interp, "m_a2"), native));
        assert!(!handle.matches_bound_method(&get(&mut interp, "m_a_tell"), native));
        assert!(!handle.matches_bound_method(&get(&mut interp, "m_b"), native));
        // Without its cached route a `Native` handle never matches.
        assert!(!handle.matches_bound_method(&get(&mut interp, "m_a2"), None));
    }

    #[test]
    fn bound_gen_send_populates_gen_send_route() {
        let mut interp = Interpreter::default();
        run(
            &mut interp,
            r#"
def gen():
    x = yield 0
    for _ in range(5):
        x = yield x * 2

def drive(fn, v):
    return fn(v)

g = gen()
s = g.send
assert drive(s, None) == 0
assert [drive(s, i) for i in range(1, 5)] == [2, 4, 6, 8]
"#,
        );
        let func = interp
            .lookup_name("drive")
            .expect("lookup succeeds")
            .expect("drive must be defined");
        let ValueKind::UserFunction(f) = func.kind() else {
            panic!("drive must be a UserFunction");
        };
        let code = f
            .precompiled_code
            .as_deref()
            .and_then(|any| any.downcast_ref::<crate::bytecode::FnCode>())
            .expect("FnCode");
        let pc = code
            .insns
            .iter()
            .position(|insn| {
                matches!(
                    insn,
                    crate::bytecode::Insn::Call(..) | crate::bytecode::Insn::CallReg { .. }
                )
            })
            .expect("plain Call site");
        match code.call_builtin_cache.borrow().get(pc) {
            Some(CallBuiltinCacheEntry::BoundMethod(entry)) => {
                assert!(entry.handle.is_gen_send(), "expected GenSend handle");
                assert!(entry.native.is_none(), "GenSend has no native route");
            }
            other => panic!("expected BoundMethod(GenSend), got {other:?}"),
        }
    }

    #[test]
    fn bound_deque_ops_route_to_direct_deque_not_native_dispatch() {
        assert!(
            std::mem::size_of::<super::DirectBoundMethod>() <= 8,
            "DirectBoundMethod grew to {} B",
            std::mem::size_of::<super::DirectBoundMethod>()
        );
        let mut interp = Interpreter::default();
        run(
            &mut interp,
            r#"
import collections

def call_ap(fn, x):
    return fn(x)

def call_pl(fn):
    return fn()

dq = collections.deque()
ap = dq.append
pl = dq.popleft
for i in range(4):
    call_ap(ap, i)
    assert call_pl(pl) == i
"#,
        );
        // `call_site_route` returns `Some(None)` for typed bound routes (`native.is_none()`).
        assert_eq!(call_site_route(&mut interp, "call_ap"), Some(None));
        assert_eq!(call_site_route(&mut interp, "call_pl"), Some(None));
    }

    #[test]
    fn re_match_fast_methods_install_on_direct_native_method() {
        let mut interp = Interpreter::default();
        run(
            &mut interp,
            r#"
import re

def get_span(m):
    return m.span()

def get_group(m, g):
    return m.group(g)

p = re.compile(r"(?P<num>\d+)")
m = p.search("abc123def")
for _ in range(3):
    assert get_span(m) == (3, 6)
    assert get_group(m, 1) == "123"
    assert get_group(m, "num") == "123"
"#,
        );
        for fn_name in ["get_span", "get_group"] {
            let func = interp
                .lookup_name(fn_name)
                .expect("lookup succeeds")
                .unwrap_or_else(|| panic!("{fn_name} must be defined"));
            let ValueKind::UserFunction(f) = func.kind() else {
                panic!("{fn_name} must be a UserFunction");
            };
            let code = f
                .precompiled_code
                .as_deref()
                .and_then(|any| any.downcast_ref::<crate::bytecode::FnCode>())
                .expect("FnCode");
            let pc = code
                .insns
                .iter()
                .position(|insn| matches!(insn, crate::bytecode::Insn::CallMethod { .. }))
                .expect("CallMethod site");
            match code.builtin_method_cache.borrow().get(pc) {
                Some(crate::bytecode::BuiltinMethodCacheEntry::NativeMethod(entry)) => {
                    assert!(
                        matches!(entry.method.fast, super::DirectNativeFast::Fn(_)),
                        "{fn_name} must install DirectNativeFast::Fn, got {:?}",
                        entry.method.fast
                    );
                }
                other => panic!("{fn_name} expected NativeMethod cache entry, got {other:?}"),
            }
        }
    }

    #[test]
    fn set_add_1arg_state_verified_returns_value_for_int_str_and_bool() {
        let s = Value::set(pyrust_core::PySet::default());
        let bm = pyrust_builtins::bound_method::bound_method("add", s.clone());
        let ValueKind::BuiltinObject { state, .. } = bm.kind() else {
            panic!("expected BuiltinObject");
        };
        for arg in [
            Value::int(7),
            Value::string("alpha"),
            Value::string("a_very_long_heap_string_for_set_add_parity_test"),
            Value::bool_(true),
            Value::bool_(false),
        ] {
            // SAFETY: `bm` is a `BoundMethodState` created by `bound_method`.
            let out = unsafe {
                Interpreter::try_call_direct_bound_method_fast_1arg_state_verified(
                    super::DirectBoundMethod::SetAdd,
                    state,
                    &arg,
                )
            }
            .expect("set.add fast path must succeed");
            assert_eq!(out, Value::none(), "expected Value::none() for {arg:?}");
        }
        assert_eq!(s.set_with(|items| items.len()), Some(5));
    }
}
