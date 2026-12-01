// Typed direct-dispatch handles for per-site `CallMethod` caches (#3379).
//
// The fast-path domain owns the per-site cache state and its guards; this
// module owns the decision of *which* built-in method a site resolves to and
// how that resolved method is executed.  The fast path never sees a method
// name table, a `pyrust_builtins` spec, or a registry key: it stores the opaque
// `Copy` handles below and hands them back here on every hit.

/// Per-kind typed route for an exact built-in container method.
#[derive(Clone, Copy, Debug)]
enum DirectContainerRoute {
    List(pyrust_builtins::list::MethodSpec),
    Dict(pyrust_builtins::dict::MethodSpec),
    Set(pyrust_builtins::set::MethodSpec),
    Str(pyrust_builtins::string::DirectMethod),
}

/// A non-dunder method on an exact built-in container receiver, resolved once
/// for a `CallMethod` site.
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
    /// `list` / `dict` / `set` publish full typed method specs; `str` caches
    /// its hottest methods (`split`, `rsplit`, `join`, #3634).  Returns `None`
    /// for other receivers/names (`tuple` / `bytes`, colder `str` methods,
    /// dunder names, and unknown names).
    pub(crate) fn resolve(receiver: &Value, method: &str) -> Option<Self> {
        let kind = BuiltinContainerKind::classify(Some(receiver))?;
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
                DirectContainerRoute::Str(pyrust_builtins::string::direct_method(method)?)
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

/// A native-class instance method (`collections.deque.append`,
/// `Counter.most_common`, …) resolved once for a `CallMethod` site.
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
    deque_op: Option<DirectDequeOp>,
}

impl DirectNativeMethod {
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
        let deque_op = match name {
            "collections.deque.append" => Some(DirectDequeOp::Append),
            "collections.deque.appendleft" => Some(DirectDequeOp::AppendLeft),
            "collections.deque.pop" => Some(DirectDequeOp::Pop),
            "collections.deque.popleft" => Some(DirectDequeOp::PopLeft),
            _ => None,
        };
        Some(Self {
            dispatch: registration.dispatch,
            deque_op,
        })
    }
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
        let kw = PyDict::default();
        match handle.route {
            DirectContainerRoute::List(spec) => {
                self.dispatch_list_container_spec(receiver, spec, pos.into_vec(), &kw)
            }
            DirectContainerRoute::Dict(spec) => {
                self.dispatch_dict_container_spec(receiver, spec, pos, &kw, false)
            }
            DirectContainerRoute::Set(spec) => {
                self.dispatch_set_container_spec(receiver, spec, pos.into_vec(), &kw)
            }
            DirectContainerRoute::Str(method) => self.call_str_method(method.name(), receiver, pos),
        }
    }

    /// Allocation-free zero-argument form of [`Self::call_direct_container_method`]
    /// for hot non-reentrant container methods (`str.split()`, `str.rsplit()`,
    /// #3634). Returns `Ok(None)` when the handle has no 0-arg fast body.
    #[inline]
    pub(crate) fn try_call_direct_container_method_0arg(
        handle: DirectContainerMethod,
        receiver: &Value,
    ) -> Result<Option<Value>> {
        match handle.route {
            DirectContainerRoute::Str(pyrust_builtins::string::DirectMethod::Split) => {
                Ok(Some(pyrust_builtins::string::split_0arg(receiver)))
            }
            DirectContainerRoute::Str(pyrust_builtins::string::DirectMethod::RSplit) => {
                Ok(Some(pyrust_builtins::string::rsplit_0arg(receiver)))
            }
            _ => Ok(None),
        }
    }

    /// Allocation-free borrowed single-argument form of
    /// [`Self::call_direct_container_method`] for hot non-reentrant container
    /// methods that only inspect their argument (`str.join(list|tuple)`,
    /// `str.split(sep)`, `str.rsplit(sep)`, #3634).
    ///
    /// Returns `Ok(Some(value))` when handled directly without cloning either
    /// receiver or argument, `Ok(None)` when the handle/argument needs the
    /// general interpreter path (e.g. generators, `str` subclasses, or mutating
    /// methods), and `Err(err)` for canonical type/value errors.
    #[inline]
    pub(crate) fn try_call_direct_container_method_1arg_ref(
        handle: DirectContainerMethod,
        receiver: &Value,
        arg: &Value,
    ) -> Result<Option<Value>> {
        match handle.route {
            DirectContainerRoute::Str(pyrust_builtins::string::DirectMethod::Join) => {
                pyrust_builtins::string::try_join_exact_seq(receiver, arg)
            }
            DirectContainerRoute::Str(pyrust_builtins::string::DirectMethod::Split) => {
                pyrust_builtins::string::try_split_1arg(receiver, arg)
            }
            DirectContainerRoute::Str(pyrust_builtins::string::DirectMethod::RSplit) => {
                pyrust_builtins::string::try_rsplit_1arg(receiver, arg)
            }
            _ => Ok(None),
        }
    }

    /// Allocation-free single-argument form of
    /// [`Self::call_direct_container_method`] for the hottest mutators
    /// (`list.append(x)`, `set.add(int | str)`).  Returns `Err(arg)` when the
    /// handle has no allocation-free body for this argument, handing the
    /// argument back for the general path.
    #[inline]
    pub(crate) fn try_call_direct_container_method_1arg(
        handle: DirectContainerMethod,
        receiver: &Value,
        arg: Value,
    ) -> Result<std::result::Result<Value, Value>> {
        match handle.route {
            DirectContainerRoute::List(spec)
                if matches!(spec.method(), pyrust_builtins::list::Method::Append) =>
            {
                receiver.list_push(arg)?;
                Ok(Ok(Value::none()))
            }
            DirectContainerRoute::Set(spec)
                if matches!(spec.method(), pyrust_builtins::set::Method::Add) =>
            {
                if let Some(i) = arg.as_int() {
                    receiver.set_add(PyKey::Int(i))?;
                    return Ok(Ok(Value::none()));
                }
                if arg.is_str() {
                    receiver.set_add(PyKey::Str(arg))?;
                    return Ok(Ok(Value::none()));
                }
                Ok(Err(arg))
            }
            _ => Ok(Err(arg)),
        }
    }

    /// Allocation-free zero-argument form of [`Self::call_direct_native_method`]
    /// for hot non-reentrant native methods (`collections.deque.pop`,
    /// `collections.deque.popleft`, #3632).
    ///
    /// Returns `Ok(Some(value))` when handled directly, `Ok(None)` when the
    /// handle has no 0-arg fast body or needs slow-path initialization/error
    /// reporting, and `Err(err)` for canonical empty-deque `IndexError`.
    #[inline]
    pub(crate) fn try_call_direct_native_method_0arg(
        handle: DirectNativeMethod,
        receiver: &Value,
    ) -> Result<Option<Value>> {
        let left = match handle.deque_op {
            Some(DirectDequeOp::Pop) => false,
            Some(DirectDequeOp::PopLeft) => true,
            _ => return Ok(None),
        };
        let Some(inst_rc) = receiver.as_py_instance_rc() else {
            return Ok(None);
        };
        let popped = {
            let inst = inst_rc.borrow();
            pyrust_builtins::deque_storage::try_pop_end(&inst, left)
        };
        match popped {
            Some(Ok(value)) => Ok(Some(value)),
            Some(Err(())) => Err(PyError::named(
                "IndexError",
                "pop from an empty deque".to_string(),
            )),
            None => Ok(None),
        }
    }

    /// Allocation-free single-argument form of
    /// [`Self::call_direct_native_method`] for hot non-reentrant native methods
    /// (`collections.deque.append`, `collections.deque.appendleft`, #3632).
    ///
    /// Returns `Ok(value)` when handled directly, or `Err(arg)` to hand `arg`
    /// back to the general native dispatch path without cloning.
    #[inline]
    pub(crate) fn try_call_direct_native_method_1arg(
        handle: DirectNativeMethod,
        receiver: &Value,
        arg: Value,
    ) -> std::result::Result<Value, Value> {
        let left = match handle.deque_op {
            Some(DirectDequeOp::Append) => false,
            Some(DirectDequeOp::AppendLeft) => true,
            _ => return Err(arg),
        };
        let Some(inst_rc) = receiver.as_py_instance_rc() else {
            return Err(arg);
        };
        let pushed = {
            let inst = inst_rc.borrow();
            pyrust_builtins::deque_storage::try_push_end(&inst, arg, left)
        };
        match pushed {
            Ok(evicted) => {
                drop(evicted);
                Ok(Value::none())
            }
            Err(arg) => Err(arg),
        }
    }

    /// Execute a cached native-class instance method: `receiver` followed by
    /// the positional `args`, exactly as `invoke_class_method` would pass them
    /// to the registry entry.
    pub(crate) fn call_direct_native_method(
        &mut self,
        handle: DirectNativeMethod,
        receiver: Value,
        args: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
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
}
