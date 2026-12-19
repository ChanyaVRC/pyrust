// Adapter boundary for callable objects supplied by the builtin layer.
//
// Generic call dispatch asks this service whether a Value is one of the
// builtin callable representations. Exact builtin names, descriptor policies,
// and special constructors stay here rather than leaking into the call router.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResolvedMethodCallShape {
    Fused,
    Expanded,
}

impl ResolvedMethodCallShape {
    /// Mirror CPython 3.12's `maybe_optimize_method_call` stack-use cutoff.
    /// Keyword calls reserve one additional slot for their names tuple.
    fn preserves_direct_descriptor_owner(self, args: &[ExpandedCallArg]) -> bool {
        const CPYTHON_METHOD_CALL_STACK_GUIDELINE: usize = 30;

        if self != Self::Fused {
            return false;
        }
        if args.len() + 1 < CPYTHON_METHOD_CALL_STACK_GUIDELINE {
            return true;
        }
        if args.len() >= CPYTHON_METHOD_CALL_STACK_GUIDELINE {
            return false;
        }
        // Exactly 29 arguments remain: positional-only calls stay fused, but
        // any keyword reserves the 30th stack slot and forces captured-call
        // semantics. Other arities never need to scan the argument names.
        args.iter().all(|arg| arg.name.is_none())
    }
}

/// Whether a `BuiltinObject` is one of the typed adapters actually handled by
/// [`Interpreter::try_call_builtin_callable`].
///
/// Python's `callable()` and argument validators consume this same inventory
/// instead of maintaining parallel category lists that can drift when a new
/// descriptor adapter is added.
pub(crate) fn is_builtin_callable_adapter(value: &Value) -> bool {
    pyrust_builtins::native_builtin_callable::as_native_static_builtin(value).is_some()
        || pyrust_builtins::classmethod::as_class_bound_any(value).is_some()
        || pyrust_builtins::super_bound_builtin::as_super_bound_builtin(value).is_some()
        || pyrust_builtins::type_call_wrapper::as_type_call_wrapper(value).is_some()
        || pyrust_builtins::type_call_wrapper::as_descr_get_wrapper(value).is_some()
        || pyrust_builtins::classmethod::as_bound_method_any(value).is_some()
        || pyrust_builtins::unbound_method_descriptor::as_unbound_method_descriptor(value).is_some()
        || pyrust_builtins::bound_method::is_bound_method(value)
        || pyrust_builtins::property::as_property_method(value).is_some()
        || pyrust_builtins::property::property_partial_slot(value)
            .is_some_and(|slot| slot.is_some())
        || pyrust_builtins::classmethod::as_class_method_get_binder(value).is_some()
        || pyrust_builtins::classmethod::as_static_method_get_binder(value).is_some()
        || pyrust_builtins::classmethod::as_static_method_any(value).is_some()
        || pyrust_builtins::numeric_attrs_descriptor::as_method_descriptor(value).is_some()
        || pyrust_builtins::generic_alias::as_generic_alias_origin(value).is_some()
}

/// Whether `value` is the callable adapter produced by binding an arbitrary
/// Python-created `classmethod` payload.
///
/// Metaclass hook gates use this typed question without decoding a concrete
/// builtin representation in the generic call runtime (#2947).
#[inline]
pub(crate) fn is_class_bound_any_callable(value: &Value) -> bool {
    pyrust_builtins::classmethod::as_class_bound_any(value).is_some()
}

/// Decode a legacy, unregistered protocol sentinel at the concrete built-in
/// adapter boundary.
///
/// New registered descriptors carry typed owner/name metadata. Generator and
/// a few historical protocol sentinels still use a qualified dispatch key;
/// generic call routing receives only the resulting method decision.
pub(crate) fn legacy_builtin_protocol_method(registry_key: &'static str) -> Option<&'static str> {
    let (type_name, method) = registry_key.split_once('.')?;
    (method.starts_with("__") && is_protocol_dunder(type_name, method)).then_some(method)
}

/// Adapt an unregistered built-in method inherited by a primitive subclass to
/// its opaque backing value.
///
/// Qualified-key decoding is intentionally confined here. The generic
/// `invoke_class_method` router consumes the ready-to-call bound value.
pub(crate) fn bind_legacy_builtin_subclass_backing(
    registry_key: &'static str,
    instance: &Value,
) -> Option<Value> {
    let (type_name, method) = registry_key.split_once('.')?;
    let backing = effective_builtin_receiver(instance, &[])?;
    (pyrust_core::builtin_type_name(&backing) == type_name)
        .then(|| pyrust_builtins::bound_method::bound_method(method, backing))
}

/// Per-GIL-group cache for the 1-arg canonical `type(x)` / `str(x)` zero-dispatch
/// hot arms and fused `TypeIsGlobal` checks (issues #4029, #4154).
///
/// Stores the canonical `type` and primitive class singleton pointers alongside
/// cloned `Value` handles for the 7 hottest primitive classes (sharing the exact
/// same `OpaqueSlot` and `Rc<RefCell<PyClass>>` as `PRIMITIVE_CLASS_VALUES`), so
/// hot `type(x)`, `str(x)`, and `type(x) is T` loops avoid per-call `gil_local!`
/// slot/vtable lookups and unnecessary `PyClass` refcount traffic.
pub(super) struct DirectTypeCallCache {
    pub(super) type_class_ptr: usize,
    pub(super) str_class_ptr: usize,
    pub(super) int_class_ptr: usize,
    pub(super) bool_class_ptr: usize,
    pub(super) none_class_ptr: usize,
    pub(super) float_class_ptr: usize,
    pub(super) list_class_ptr: usize,
    pub(super) tuple_class_ptr: usize,
    pub(super) dict_class_ptr: usize,
    pub(super) set_class_ptr: usize,
    pub(super) range_class_ptr: usize,
    int_val: Value,
    str_val: Value,
    bool_val: Value,
    none_val: Value,
    float_val: Value,
    list_val: Value,
    tuple_val: Value,
    true_str: Value,
    false_str: Value,
    none_str: Value,
}

#[inline]
fn py_class_ptr_of_value(value: &Value) -> usize {
    match value.kind() {
        ValueKind::PyClass(class) => Rc::as_ptr(class) as usize,
        _ => 0,
    }
}

impl DirectTypeCallCache {
    #[inline]
    pub(super) fn resolve_unary(&self, argument: &Value) -> Option<Value> {
        if argument.is_unset() {
            return None;
        }
        if argument.as_inline_int().is_some() {
            return Some(self.int_val.clone());
        }
        if argument.is_str() {
            return Some(self.str_val.clone());
        }
        if argument.is_bool() {
            return Some(self.bool_val.clone());
        }
        if argument.is_none() {
            return Some(self.none_val.clone());
        }
        if argument.is_float() {
            return Some(self.float_val.clone());
        }
        if argument.is_list() {
            return Some(self.list_val.clone());
        }
        if argument.is_heap_tuple() {
            return Some(self.tuple_val.clone());
        }
        Some(value_class_slow(argument))
    }

    /// Out-of-line fast path for canonical 1-argument `str(x)` on exact
    /// `int` (`i64`), `str`, `bool`, and `None` values (#4154).
    ///
    /// Kept `#[inline(never)]` so the 20-byte decimal formatting stack buffer
    /// inside `Value::int_string` never enlarges `run_bytecode_inner_impl`'s
    /// frame. Subclasses (`PyInstance`, including `str`/`int` subclasses),
    /// `BigInt`s, floats, unset registers, and all other types return `None`
    /// and fall back to canonical `str()` dispatch.
    #[inline(never)]
    pub(super) fn resolve_str_unary(&self, argument: &Value) -> Option<Value> {
        if let Some(n) = argument.as_inline_int() {
            return Some(Value::int_string(n));
        }
        if argument.is_str() {
            return Some(argument.clone());
        }
        if argument.is_bool() {
            return Some(if argument.as_bool() {
                self.true_str.clone()
            } else {
                self.false_str.clone()
            });
        }
        if argument.is_none() {
            return Some(self.none_str.clone());
        }
        if let ValueKind::Int(n) = argument.kind() {
            return Some(Value::int_string(n));
        }
        None
    }

    /// Allocation-free exact-type identity test (`type(argument) is target`)
    /// where `target_ptr` is the live `Rc<RefCell<PyClass>>` pointer of `target`
    /// (#4154).
    #[inline]
    pub(super) fn is_exact_type(&self, argument: &Value, target_ptr: usize) -> bool {
        debug_assert!(!argument.is_unset());
        if argument.as_inline_int().is_some() {
            return target_ptr == self.int_class_ptr;
        }
        if argument.is_str() {
            return target_ptr == self.str_class_ptr;
        }
        if argument.is_bool() {
            return target_ptr == self.bool_class_ptr;
        }
        if argument.is_none() {
            return target_ptr == self.none_class_ptr;
        }
        if argument.is_float() {
            return target_ptr == self.float_class_ptr;
        }
        if argument.is_list() {
            return target_ptr == self.list_class_ptr;
        }
        if argument.is_heap_tuple() {
            return target_ptr == self.tuple_class_ptr;
        }
        if let Some(inst) = argument.as_py_instance_rc() {
            return Rc::as_ptr(&inst.borrow().class) as usize == target_ptr;
        }
        if matches!(argument.kind(), ValueKind::Dict(_)) {
            return target_ptr == self.dict_class_ptr;
        }
        if argument.is_tuple() {
            return target_ptr == self.tuple_class_ptr;
        }
        is_exact_type_slow(argument, target_ptr)
    }
}

#[cold]
#[inline(never)]
fn value_class_slow(argument: &Value) -> Value {
    value_class(argument)
}

#[cold]
#[inline(never)]
fn is_exact_type_slow(argument: &Value, target_ptr: usize) -> bool {
    let actual = value_class(argument);
    matches!(actual.kind(), ValueKind::PyClass(class) if Rc::as_ptr(class) as usize == target_ptr)
}

// Thread-local justification:
// (a) Why `gil_local!`: Caches the raw pointer identity of this GIL group's
//     canonical `type` / primitive class singletons and cloned `Value` handles
//     for the 7 hottest primitive classes so the 1-arg `type(x)`, 1-arg
//     `str(x)`, and fused `TypeIsGlobal` arms verify exact pointer identity
//     without per-call `gil_local!` slot/vtable lookups or `Rc` cloning
//     (issues #4029, #4154).
// (b) Multi-interpreter / multi-threaded impact: `gil_local!` shares the exact
//     same singleton pointers and primitive class `Value`s across Python
//     threads under one GIL while isolating independent interpreters on
//     separate OS threads.
pyrust_core::gil_local! {
    static DIRECT_TYPE_CALL_CACHE: DirectTypeCallCache = {
        let int_val = value_class(&Value::int(0));
        let str_val = value_class(&Value::string(""));
        let bool_val = value_class(&Value::bool_(false));
        let none_val = value_class(&Value::none());
        let float_val = value_class(&Value::float(0.0));
        let list_val = value_class(&Value::list(Vec::new()));
        let tuple_val = value_class(&Value::tuple(Vec::new()));
        let (dict_class_ptr, set_class_ptr) =
            crate::interpreter::PRIMITIVE_CLASSES.with(|classes| {
                (
                    Rc::as_ptr(&classes.dict_class) as usize,
                    Rc::as_ptr(&classes.set_class) as usize,
                )
            });
        DirectTypeCallCache {
            type_class_ptr: Rc::as_ptr(&type_class_singleton()) as usize,
            str_class_ptr: py_class_ptr_of_value(&str_val),
            int_class_ptr: py_class_ptr_of_value(&int_val),
            bool_class_ptr: py_class_ptr_of_value(&bool_val),
            none_class_ptr: py_class_ptr_of_value(&none_val),
            float_class_ptr: py_class_ptr_of_value(&float_val),
            list_class_ptr: py_class_ptr_of_value(&list_val),
            tuple_class_ptr: py_class_ptr_of_value(&tuple_val),
            dict_class_ptr,
            set_class_ptr,
            range_class_ptr: Rc::as_ptr(&crate::interpreter::range_class_singleton()) as usize,
            int_val,
            str_val,
            bool_val,
            none_val,
            float_val,
            list_val,
            tuple_val,
            true_str: Value::string("True"),
            false_str: Value::string("False"),
            none_str: Value::string("None"),
        }
    };
}

impl Interpreter {
    /// Call a value resolved by a `CallMethod` opcode without exposing its
    /// concrete builtin representation to the fast-path domain.
    ///
    /// A compiler-fused positional/keyword call within CPython's stack-use
    /// cutoff is a direct descriptor invocation only when the resolved bound
    /// callable still targets the object on which the lookup occurred. Larger
    /// calls, expanded calls, and callables returned from an unrelated
    /// attribute/property keep normal captured-bound-method semantics.
    pub(super) fn call_resolved_method(
        &mut self,
        lookup_receiver: &Value,
        resolved: Value,
        args: &[ExpandedCallArg],
        shape: ResolvedMethodCallShape,
    ) -> Result<Value> {
        // A bound method carrying an exact descriptor target (an aliased
        // native method) must call that target, not re-resolve its name.
        if shape.preserves_direct_descriptor_owner(args)
            && pyrust_builtins::bound_method::target_descriptor(&resolved).is_none()
            && let Some((name, receiver)) =
                pyrust_builtins::bound_method::as_bound_method(&resolved)
            && receiver.is_identical_to(lookup_receiver)
        {
            return self.call_bound_method_dispatch(name, receiver, args);
        }
        self.call_function_expanded(resolved, args)
    }

    /// Direct zero-dispatch fast path for canonical 1-argument builtins at
    /// plain `Insn::Call` sites when `sys.setprofile` is inactive.
    ///
    /// - `len(x)` (#3679): returns `Value::int(n)` directly for exact built-in
    ///   containers (`list`, `tuple`, `str`, `bytes`, `dict`, `set`, in-range
    ///   `range`, safe `BuiltinObject` containers such as `bytearray`/
    ///   `frozenset`/dict views, and exact `collections.deque` with its native
    ///   `__len__` descriptor and backing storage).
    /// - `id(x)` (#2956): reads the one canonical definition,
    ///   [`Value::object_id`], guarded by `!self.audit_hooks_active`.
    /// - `abs(x)`, `bool(x)`, `ord(x)`, `chr(x)` (#4163): exact primitive/
    ///   container fast paths with clean fallback for subclasses, `PyInstance`,
    ///   surrogates, `i64::MIN`, and error cases.
    ///
    /// Returns `None` for any other builtin, uninitialized register slots,
    /// `range` lengths overflowing `i64`, subclasses/custom dunders, or
    /// unsupported/error values so the caller falls through to canonical
    /// dispatch.
    #[inline]
    pub(super) fn try_direct_unary_builtin_call(
        &self,
        builtin_name: &'static str,
        argument: &Value,
    ) -> Option<Value> {
        if argument.is_unset() {
            return None;
        }
        match builtin_name {
            "len" => Self::try_direct_builtin_len(argument),
            "id" if !self.audit_hooks_active => Some(argument.object_id()),
            "abs" | "bool" | "ord" | "chr" | "callable" => {
                Self::try_direct_unary_builtin_call_ext(builtin_name, argument)
            }
            _ => None,
        }
    }

    #[inline(never)]
    fn try_direct_unary_builtin_call_ext(
        builtin_name: &'static str,
        argument: &Value,
    ) -> Option<Value> {
        match builtin_name {
            "abs" => Self::try_direct_builtin_abs(argument),
            "bool" => Self::try_direct_builtin_bool(argument),
            "ord" => Self::try_direct_builtin_ord_inline(argument),
            "chr" => Self::try_direct_builtin_chr_inline(argument),
            "callable" => Some(Self::try_direct_builtin_callable(argument)),
            _ => None,
        }
    }

    /// Zero-dispatch fast path for canonical 1-argument `callable(x)` (#4246).
    ///
    /// All non-`Opaque` `Value`s (`int`, `bool`, `None`, `float`, `str`,
    /// `list`, `tuple`, `NotImplemented`, `Ellipsis`) are guaranteed
    /// non-callable and return `False` in one tag check; `Opaque` values
    /// delegate to the out-of-line helper mirroring `builtins/services.rs`
    /// bit-for-bit (including class-MRO-only `__call__` lookup on instances).
    #[inline(always)]
    pub(super) fn try_direct_builtin_callable(argument: &Value) -> Value {
        let Some(opaque) = argument.as_opaque() else {
            return Value::bool_(false);
        };
        Self::try_direct_builtin_callable_opaque(argument, opaque)
    }

    #[inline(never)]
    fn try_direct_builtin_callable_opaque(argument: &Value, opaque: &pyrust_core::Opaque) -> Value {
        match opaque {
            pyrust_core::Opaque::UserFunction(_)
            | pyrust_core::Opaque::BoundMethod { .. }
            | pyrust_core::Opaque::ClassBoundMethod { .. }
            | pyrust_core::Opaque::PyClass(_) => Value::bool_(true),
            pyrust_core::Opaque::BuiltinObject { .. } => {
                Value::bool_(is_builtin_callable_adapter(argument))
            }
            pyrust_core::Opaque::PyInstance(inst) => {
                Value::bool_(crate::interpreter::instance_class_has_call_attr(inst))
            }
            _ => Value::bool_(false),
        }
    }

    #[inline]
    pub(super) fn try_direct_builtin_abs(argument: &Value) -> Option<Value> {
        if let Some(n) = argument.as_inline_int() {
            return Some(Value::int(n.abs()));
        }
        match argument.kind() {
            ValueKind::Int(n) => n.checked_abs().map(Value::int),
            ValueKind::Bool(b) => Some(Value::int(i64::from(b))),
            ValueKind::Float(f) => Some(Value::float(f.abs())),
            _ => None,
        }
    }

    #[inline]
    pub(super) fn try_direct_builtin_bool(argument: &Value) -> Option<Value> {
        if let Some(b) = argument.try_scalar_truthiness() {
            return Some(Value::bool_(b));
        }
        if let Some(len) = argument.list_len() {
            return Some(Value::bool_(len != 0));
        }
        match argument.kind() {
            ValueKind::Int(n) => Some(Value::bool_(n != 0)),
            ValueKind::Float(f) => Some(Value::bool_(f != 0.0)),
            ValueKind::Str(s) => Some(Value::bool_(!s.is_empty())),
            ValueKind::Bytes(b) => Some(Value::bool_(!b.is_empty())),
            ValueKind::Tuple(items) => Some(Value::bool_(!items.is_empty())),
            ValueKind::Dict(d) => Some(Value::bool_(!d.is_empty())),
            ValueKind::Set(s) => Some(Value::bool_(!s.is_empty())),
            _ => None,
        }
    }

    #[inline(never)]
    fn try_direct_builtin_bool_cold(argument: &Value) -> Option<Value> {
        if argument.is_unset() {
            return None;
        }
        Self::try_direct_builtin_bool(argument)
    }

    /// Out-of-line fast path for canonical 1-argument `set(x)` on exact `list`
    /// and `tuple` inputs containing only pure primitive keys (`int`, `str`,
    /// `bool`, `None`), reusing `POOL_SET` capacity via
    /// [`PySet::fill_primitive_prefix`] (#4210).
    ///
    /// If any element mid-list/tuple is non-primitive (unhashable, custom
    /// `__hash__`/`__eq__`, float, tuple, etc.), releases the source borrow
    /// cleanly and returns `None` so canonical `set()` dispatch handles
    /// mutation-during-iteration and error semantics identically to CPython.
    #[inline(never)]
    pub(super) fn try_direct_builtin_set(argument: &Value) -> Option<Value> {
        if argument.is_list() {
            let (set_val, resume_idx) = argument
                .list_with(|items| Value::set_build_with(|set| set.fill_primitive_prefix(items)))?;
            return resume_idx.is_none().then_some(set_val);
        }
        if let Some(items) = argument.as_tuple() {
            let (set_val, resume_idx) =
                Value::set_build_with(|set| set.fill_primitive_prefix(items));
            return resume_idx.is_none().then_some(set_val);
        }
        None
    }

    /// Fast path for canonical 1-argument `range(stop)` on inline `i48`
    /// integers (#4233).
    ///
    /// `bool`, `BigInt`, boxed 64-bit ints, `__index__` objects, and invalid
    /// types return `None` so `exec_call_global_unary_slow` delegates to
    /// canonical `range()` construction.
    #[inline(always)]
    pub(super) fn try_direct_builtin_range(argument: &Value) -> Option<Value> {
        argument
            .as_inline_int()
            .map(|stop| Value::range(0, stop, 1))
    }

    #[inline(always)]
    pub(super) fn try_direct_builtin_ord_inline(argument: &Value) -> Option<Value> {
        if let Some(s) = argument.as_str() {
            let bytes = s.as_bytes();
            if bytes.len() == 1 && bytes[0] < 0x80 {
                return Some(Value::int(i64::from(bytes[0])));
            }
            let mut cps = pyrust_core::cesu8_codepoints(s);
            let first = cps.next()?;
            return cps.next().is_none().then(|| Value::int(i64::from(first)));
        }
        if let ValueKind::Bytes(b) = argument.kind() {
            return (b.len() == 1).then(|| Value::int(i64::from(b[0])));
        }
        None
    }

    #[inline(always)]
    pub(super) fn try_direct_builtin_chr_inline(argument: &Value) -> Option<Value> {
        if let Some(n) = argument.as_inline_int() {
            if (0..=0x10_FFFF).contains(&n)
                && let Some(ch) = char::from_u32(n as u32)
            {
                let mut buf = [0u8; 4];
                return Some(Value::string(ch.encode_utf8(&mut buf)));
            }
            return None;
        }
        if argument.is_bool() {
            return Some(Value::string(if argument.as_bool() {
                "\x01"
            } else {
                "\x00"
            }));
        }
        None
    }

    /// Dispatch a fused `CallGlobalUnary` builtin-function hit by its
    /// optimizer-assigned `expected_tag` and live global-cache `builtin_name`
    /// (#4163, #4249). Keeps concrete Python builtin names confined to
    /// `builtin_methods`.
    ///
    /// Hoists `UNARY_BUILTIN_LEN` first and handles `UNARY_BUILTIN_CALLABLE`
    /// (tag 10) outside the compact `0..=5` match so LLVM does not emit a
    /// sparse 11-entry jump table in `exec_call_global_unary_insn`.
    #[inline(always)]
    pub(super) fn try_direct_tagged_unary_builtin_call(
        &self,
        expected_tag: u8,
        builtin_name: &'static str,
        argument: &Value,
    ) -> Option<Value> {
        use crate::bytecode::Insn;

        if expected_tag == Insn::UNARY_BUILTIN_LEN {
            return (builtin_name == "len")
                .then(|| Self::try_direct_builtin_len(argument))
                .flatten();
        }
        if expected_tag == Insn::UNARY_BUILTIN_CALLABLE {
            return (builtin_name == "callable")
                .then(|| Self::try_direct_builtin_callable(argument));
        }
        match expected_tag {
            Insn::UNARY_BUILTIN_ABS if builtin_name == "abs" => {
                Self::try_direct_builtin_abs(argument)
            }
            Insn::UNARY_BUILTIN_ID if builtin_name == "id" && !self.audit_hooks_active => {
                Some(argument.object_id())
            }
            Insn::UNARY_BUILTIN_ORD if builtin_name == "ord" => {
                Self::try_direct_builtin_ord_inline(argument)
            }
            Insn::UNARY_BUILTIN_CHR if builtin_name == "chr" => {
                Self::try_direct_builtin_chr_inline(argument)
            }
            _ => None,
        }
    }

    /// Whether a zero-clone global-cache builtin hit names canonical
    /// `isinstance` (#4163).
    #[inline(always)]
    pub(super) fn is_canonical_isinstance_builtin(builtin_name: &'static str) -> bool {
        builtin_name == "isinstance"
    }

    /// Whether a zero-clone global-cache builtin hit names canonical
    /// `issubclass` (#4221).
    #[inline(always)]
    pub(super) fn is_canonical_issubclass_builtin(builtin_name: &'static str) -> bool {
        builtin_name == "issubclass"
    }

    /// Zero-clone `issubclass(cls, classinfo)` fast path on two borrowed
    /// `PyClass` references for fused [`crate::bytecode::Insn::IsSubclassGlobal`]
    /// (#4221).
    ///
    /// Mirrors [`crate::interpreter::issubclass_fast`] bit-for-bit: verifies
    /// `classinfo` is hook-free (canonical `object`, primitive, or stamped
    /// plain target under its current `(mutation_version, class_epoch)` stamp
    /// for `ISSUBCLASS_PLAIN_TARGET_KNOWN | ISSUBCLASS_PLAIN_TARGET`) before
    /// checking `Rc::ptr_eq` and `class_is_subclass_of`, so metaclass
    /// `__subclasscheck__`, `abc.ABCMeta`, `Protocol`, and class mutations
    /// always fall back to canonical `issubclass`.
    #[inline]
    pub(super) fn try_issubclass_fast_classes(
        cls_rc: &Rc<RefCell<PyClass>>,
        classinfo_rc: &Rc<RefCell<PyClass>>,
    ) -> Option<bool> {
        const ISSUBCLASS_PLAIN_BITS: u8 = (1u8 << 4) | (1u8 << 5);
        let is_plain = {
            let classinfo_borrowed = classinfo_rc.borrow();
            match classinfo_borrowed.canonical_tag {
                Some(pyrust_core::CanonicalClassTag::Object) => return Some(true),
                Some(tag) => tag.is_primitive(),
                None => {
                    let (cached_version, cached_epoch, bits) =
                        classinfo_borrowed.isinstance_plan_cache.get()?;
                    (bits & ISSUBCLASS_PLAIN_BITS) == ISSUBCLASS_PLAIN_BITS
                        && pyrust_core::class_cache_stamp_matches(
                            classinfo_borrowed.mutation_version.get(),
                            cached_version,
                            cached_epoch,
                        )
                }
            }
        };
        if !is_plain {
            return None;
        }
        if Rc::ptr_eq(cls_rc, classinfo_rc) {
            return Some(true);
        }
        Some(crate::interpreter::class_is_subclass_of(
            cls_rc,
            classinfo_rc,
        ))
    }

    /// Direct zero-dispatch fast path for canonical 2-argument builtins at
    /// plain `Insn::Call` sites when `sys.setprofile` is inactive (issues
    /// #3820, #3916).
    ///
    /// - `isinstance(obj, classinfo)`: runs [`crate::interpreter::isinstance_fast`]
    ///   following CPython 3.12's `Py_IS_TYPE` order and per-class plan stamps.
    /// - `issubclass(cls, classinfo)`: runs [`crate::interpreter::issubclass_fast`]
    ///   for plain `PyClass`-vs-`PyClass` checks using per-class plan stamps.
    ///
    /// Returns `None` for any other builtin, uninitialized register slots,
    /// uncached or hook-bearing targets, custom `__class__` receivers, unions,
    /// or invalid `classinfo` so the caller falls through to canonical dispatch.
    #[inline]
    pub(super) fn try_direct_binary_builtin_call(
        builtin_name: &'static str,
        arg0: &Value,
        arg1: &Value,
    ) -> Option<Value> {
        if arg0.is_unset() || arg1.is_unset() {
            return None;
        }
        match builtin_name {
            "isinstance" => crate::interpreter::isinstance_fast(arg0, arg1).map(Value::bool_),
            "issubclass" => crate::interpreter::issubclass_fast(arg0, arg1).map(Value::bool_),
            _ => None,
        }
    }

    #[cold]
    #[inline(never)]
    fn init_direct_type_call_cache_ptr() -> *const DirectTypeCallCache {
        DIRECT_TYPE_CALL_CACHE.with(std::ptr::from_ref)
    }

    #[inline]
    pub(super) fn direct_type_call_cache(cache_ptr: &mut *const ()) -> &DirectTypeCallCache {
        let ptr = *cache_ptr as *const DirectTypeCallCache;
        if !ptr.is_null() {
            // SAFETY: `ptr` was obtained from `DIRECT_TYPE_CALL_CACHE.with` in
            // this same `run_bytecode_inner_impl` frame. `GilLocalKey` pins its
            // `Box<dyn Any>` on the heap for the entire lifetime of
            // `HotTlsOwner`, which outlives every VM frame on this interpreter.
            unsafe { &*ptr }
        } else {
            let fresh = Self::init_direct_type_call_cache_ptr();
            *cache_ptr = fresh as *const ();
            // SAFETY: Same heap-pinned `GilLocalKey` lifetime guarantee.
            unsafe { &*fresh }
        }
    }

    /// Direct zero-dispatch fast path for canonical 1-argument `type(x)` and
    /// `str(x)` at plain `Insn::Call` sites when `sys.setprofile` is inactive
    /// (issues #4029, #4154).
    ///
    /// Lazily caches the heap-pinned pointer to this GIL group's
    /// [`DirectTypeCallCache`] in `cache_ptr` (owned by the active
    /// `run_bytecode_inner_impl` frame) so hot loops verify strict pointer
    /// identity without per-call `gil_local!` slot/vtable lookups or
    /// `call_builtin_cache` probes.
    ///
    /// Returns `None` for non-canonical classes, unsupported `str()` operand
    /// types (subclasses, `BigInt`, floats, etc.), or uninitialized register
    /// slots so the caller falls through to canonical dispatch.
    #[inline]
    pub(super) fn try_direct_unary_type_call_cached(
        cache_ptr: &mut *const (),
        class_ptr: usize,
        argument: &Value,
    ) -> Option<Value> {
        let cache = Self::direct_type_call_cache(cache_ptr);
        if cache.type_class_ptr == class_ptr {
            return cache.resolve_unary(argument);
        }
        if cache.str_class_ptr == class_ptr {
            return cache.resolve_str_unary(argument);
        }
        if cache.bool_class_ptr == class_ptr {
            return Self::try_direct_builtin_bool_cold(argument);
        }
        None
    }

    /// Out-of-line 1-arg `PyClass` fast path for `Insn::CallReg` (issue #4249).
    ///
    /// Returns an owned `Value` in a register (with `Value::unset()` as the
    /// miss sentinel) so `run_bytecode_inner_impl` avoids both an
    /// `Option<Value>` sret stack slot and the 14-field `UnwindState` spill
    /// into `vm_exec_call_reg` for local `ty = type; ty(x)` / `s = str; s(x)` /
    /// `b = bool; b(x)` calls.
    #[inline(never)]
    pub(crate) fn try_call_reg_unary_type_fast(
        cache_ptr: &mut *const (),
        class_ptr: usize,
        argument: &Value,
    ) -> Value {
        if argument.is_unset() {
            return Value::unset();
        }
        Self::try_direct_unary_type_call_cached(cache_ptr, class_ptr, argument)
            .unwrap_or_else(Value::unset)
    }

    /// Stateless wrapper around [`Self::try_direct_unary_type_call_cached`] for
    /// unit tests verifying strict canonical `type` pointer identity (#4029).
    #[cfg(test)]
    pub(super) fn try_direct_unary_type_call(class_ptr: usize, argument: &Value) -> Option<Value> {
        let mut cache_ptr = std::ptr::null();
        Self::try_direct_unary_type_call_cached(&mut cache_ptr, class_ptr, argument)
    }

    #[inline(always)]
    pub(super) fn try_direct_builtin_len(argument: &Value) -> Option<Value> {
        // Inline only the 3-instruction `TAG_LIST` check so `len(list)` stays
        // in `exec_call_global_unary_insn` without an out-of-line prolog (#4249).
        if let Some(length) = argument.list_len() {
            return Some(Value::int(length as i64));
        }
        Self::try_direct_builtin_len_nonlist(argument)
    }

    #[inline(never)]
    fn try_direct_builtin_len_nonlist(argument: &Value) -> Option<Value> {
        if argument.is_str() {
            return Some(Value::int(argument.str_codepoint_len() as i64));
        }
        match argument.kind() {
            ValueKind::Tuple(items) => Some(Value::int(items.len() as i64)),
            ValueKind::Bytes(rc) => Some(Value::int(rc.len() as i64)),
            ValueKind::Dict(items) => Some(Value::int(items.len() as i64)),
            ValueKind::Set(items) => Some(Value::int(items.len() as i64)),
            ValueKind::Range { start, stop, step } => {
                i64::try_from(pyrust_core::range_len(start, stop, step))
                    .ok()
                    .map(Value::int)
            }
            ValueKind::BuiltinObject { ops, state }
                if !pyrust_builtins::mapping_proxy::is_object_proxy_ops(ops)
                    && !pyrust_builtins::memoryview::is_memoryview_ops(ops) =>
            {
                ops.len(state).map(|n| Value::int(n as i64))
            }
            ValueKind::PyInstance(inst) => Self::try_direct_deque_len(inst),
            _ => None,
        }
    }

    fn try_direct_deque_len(inst: &Rc<RefCell<pyrust_core::PyInstance>>) -> Option<Value> {
        let borrowed = inst.borrow();
        let class_borrowed = borrowed.class.borrow();
        let method = class_borrowed.attrs.get("__len__")?;
        if pyrust_builtins::deque_storage::is_len_builtin(method) {
            pyrust_builtins::deque_storage::try_instance_len(&borrowed)
                .map(|n| Value::int(n as i64))
        } else {
            None
        }
    }

    /// Does [`Self::call_class_after_primitive_miss`] route `class` to a
    /// typing-marker or canonical-class adapter instead of ordinary Python
    /// construction?
    ///
    /// The call-site construction plan (issue #3383) asks this once when a
    /// plan is resolved, so the adapter set stays owned by this domain and a
    /// planned class can never bypass an adapter added below.
    pub(super) fn class_has_construction_adapter(class: &Rc<RefCell<PyClass>>) -> bool {
        pyrust_builtins::typing_marker::classify(class).is_some()
            || matches!(
                class.borrow().canonical_tag,
                Some(
                    pyrust_core::CanonicalClassTag::MappingProxy
                        | pyrust_core::CanonicalClassTag::GenericAlias
                )
            )
    }

    /// Continue class dispatch after the caller has proved that the exact
    /// identity is absent from `PRIMITIVE_CLASS_DISPATCH`.
    ///
    /// Both generic calls and the per-PC call cache use this one continuation,
    /// so a cache miss never probes the primitive map twice. The ordering of
    /// typing markers, MappingProxyType, GenericAlias, and ordinary Python
    /// construction remains the pre-cache ordering.
    #[inline]
    pub(super) fn call_class_after_primitive_miss(
        &mut self,
        class: Rc<RefCell<PyClass>>,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        if let Some(value) = self.try_call_typing_marker(&class, args)? {
            return Ok(value);
        }
        let canonical_tag = class.borrow().canonical_tag;
        match canonical_tag {
            Some(pyrust_core::CanonicalClassTag::MappingProxy) => {
                return construct_mapping_proxy(args);
            }
            Some(pyrust_core::CanonicalClassTag::GenericAlias) => {
                if args.iter().any(|arg| arg.name.is_some()) {
                    return Err(pyrust_core::type_err!(
                        "GenericAlias() takes no keyword arguments"
                    ));
                }
                if args.len() != 2 {
                    return Err(pyrust_core::type_err!(
                        "GenericAlias expected 2 arguments, got {}",
                        args.len()
                    ));
                }
                let origin = args[0].value.clone();
                let index = args[1].value.clone();
                let type_args = if matches!(index.kind(), ValueKind::Tuple(_)) {
                    index
                } else {
                    Value::tuple(vec![index])
                };
                return Ok(pyrust_builtins::generic_alias::generic_alias(
                    origin, type_args,
                ));
            }
            _ => {}
        }
        self.call_class_expanded(class, args)
    }

    /// Invoke a native classmethod recovered from a validated attribute-cache
    /// plan.
    ///
    /// The descriptor provider owns target identity and receiver construction;
    /// this callable adapter owns prepending that receiver and dispatching the
    /// wrapped registry builtin.  The fast-path domain therefore never
    /// interprets a Python method name or a builtin registry key.
    pub(super) fn try_call_cached_native_class_method(
        &mut self,
        plan: &pyrust_builtins::classmethod::NativeClassMethodCachePlan,
        class: &Rc<RefCell<PyClass>>,
        args: &[Value],
    ) -> Option<Result<Value>> {
        let (wrapped, receiver) =
            pyrust_builtins::classmethod::cached_native_class_method_call(plan, class)?;
        let mut combined = std::mem::take(&mut self.cold.invoke_arg_buf);
        combined.clear();
        combined.push(ExpandedCallArg {
            name: None,
            value: receiver,
        });
        combined.extend(
            args.iter()
                .cloned()
                .map(|value| ExpandedCallArg { name: None, value }),
        );
        let result = self.call_builtin_function_value(&wrapped, &combined);
        combined.clear();
        self.cold.invoke_arg_buf = combined;
        Some(result)
    }

    pub(super) fn try_call_builtin_callable(
        &mut self,
        function: &Value,
        args: &[ExpandedCallArg],
    ) -> Result<Option<Value>> {
        if let Some(call) =
            pyrust_builtins::native_builtin_callable::as_native_static_builtin(function)
        {
            if let Some(intrinsic) = call.intrinsic {
                let result = match intrinsic {
                    pyrust_builtins::native_builtin_callable::NativeBuiltinIntrinsic::IndexProtocol => {
                        if args.iter().any(|arg| arg.name.is_some()) {
                            return Err(pyrust_core::type_err!(
                                "_operator.index() takes no keyword arguments"
                            ));
                        }
                        if args.len() != 1 {
                            return Err(pyrust_core::type_err!(
                                "_operator.index() takes exactly one argument ({} given)",
                                args.len()
                            ));
                        }
                        let result = self.value_to_index(&args[0].value, |value| {
                            pyrust_core::type_err!(
                                "'{}' object cannot be interpreted as an integer",
                                pyrust_core::builtin_type_name(value)
                            )
                        })?;
                        if let ValueKind::Bool(value) = result.kind() {
                            Value::int(value as i64)
                        } else {
                            result
                        }
                    }
                };
                return Ok(Some(result));
            }
            if let Some(receiver) = call.receiver {
                // The descriptor provider guarantees that native class-bound
                // wrappers contain a BuiltinFunction. Dispatch that payload at
                // this adapter boundary instead of recursively entering the
                // generic callable classifier and probing every adapter again.
                let mut combined = std::mem::take(&mut self.cold.invoke_arg_buf);
                combined.clear();
                combined.push(ExpandedCallArg {
                    name: None,
                    value: receiver,
                });
                combined.extend(args.iter().cloned());
                let result = if matches!(call.wrapped.kind(), ValueKind::BuiltinFunction(_)) {
                    self.call_builtin_function_value(&call.wrapped, &combined)
                } else {
                    self.call_function_expanded(call.wrapped, &combined)
                };
                combined.clear();
                self.cold.invoke_arg_buf = combined;
                return result.map(Some);
            }
            if matches!(call.wrapped.kind(), ValueKind::BuiltinFunction(_)) {
                return self
                    .call_builtin_function_value(&call.wrapped, args)
                    .map(Some);
            }
            return self.call_function_expanded(call.wrapped, args).map(Some);
        }

        if let Some((wrapped, class)) = pyrust_builtins::classmethod::as_class_bound_any(function) {
            let mut combined = ExpandedArgBuf::with_capacity(args.len() + 1);
            combined.push(ExpandedCallArg {
                name: None,
                value: Value::py_class(class),
            });
            combined.extend(args.iter().cloned());
            return self.call_function_expanded(wrapped, &combined).map(Some);
        }

        if let Some((fn_name, instance)) =
            pyrust_builtins::super_bound_builtin::as_super_bound_builtin(function)
        {
            if let Some(dispatch) = crate::builtin_registry::lookup(&fn_name) {
                let mut combined = ExpandedArgBuf::with_capacity(args.len() + 1);
                combined.push(ExpandedCallArg {
                    name: None,
                    value: instance,
                });
                combined.extend(args.iter().cloned());
                return dispatch(self, &combined).map(Some);
            }
            if matches!(fn_name.as_str(), "module.__init__" | "module.__repr__") {
                let mut combined = ExpandedArgBuf::with_capacity(args.len() + 1);
                combined.push(ExpandedCallArg {
                    name: None,
                    value: instance,
                });
                combined.extend(args.iter().cloned());
                return match fn_name.as_str() {
                    "module.__init__" => call_module_init(&combined).map(Some),
                    "module.__repr__" => call_module_repr(&combined).map(Some),
                    _ => unreachable!(),
                };
            }
            if let Some(method_name) = fn_name.split_once('.').map(|(_, method)| method) {
                if is_mutable_builtin_inplace_dunder(method_name)
                    && let Some(backing) = builtin_data_backing(&instance)
                {
                    let bound =
                        pyrust_builtins::bound_method::bound_method(method_name, backing.clone());
                    let result = self.call_function_expanded(bound, args)?;
                    return Ok(Some(restore_builtin_subclass_inplace_result(
                        method_name,
                        &instance,
                        &backing,
                        result,
                    )));
                }
                let receiver = builtin_data_backing(&instance).unwrap_or(instance);
                let bound = pyrust_builtins::bound_method::bound_method(method_name, receiver);
                return self.call_function_expanded(bound, args).map(Some);
            }
        }

        if let Some(class) = pyrust_builtins::type_call_wrapper::as_type_call_wrapper(function) {
            return self.call_function_expanded(class, args).map(Some);
        }

        if let Some(bound) = pyrust_builtins::type_call_wrapper::as_descr_get_wrapper(function) {
            return self.call_function_descr_get(bound, args).map(Some);
        }

        if let Some((wrapped, receiver)) =
            pyrust_builtins::classmethod::as_bound_method_any(function)
        {
            let mut combined = ExpandedArgBuf::with_capacity(args.len() + 1);
            combined.push(ExpandedCallArg {
                name: None,
                value: receiver,
            });
            combined.extend(args.iter().cloned());
            return self.call_function_expanded(wrapped, &combined).map(Some);
        }

        if matches!(function.kind(), ValueKind::BuiltinFunction(_)) {
            return self.call_builtin_function_value(function, args).map(Some);
        }

        if let Some((owner_value, method, callable)) =
            pyrust_builtins::unbound_method_descriptor::as_unbound_method_descriptor(function)
        {
            let ValueKind::PyClass(owner) = owner_value.kind() else {
                return self.call_function_expanded(callable, args).map(Some);
            };
            let owner = Rc::clone(owner);
            let owner_display = class_descriptor_display_name(&owner);
            let owner_bare = owner.borrow().qualname.clone();
            let receiver = args
                .iter()
                .find(|arg| arg.name.is_none())
                .map(|arg| &arg.value)
                .ok_or_else(|| {
                    pyrust_core::type_err!(
                        "unbound method {owner_bare}.{method}() needs an argument"
                    )
                })?;
            let receiver_matches = match receiver.kind() {
                ValueKind::PyInstance(instance) => {
                    class_is_subclass_of(&Rc::clone(&instance.borrow().class), &owner)
                }
                _ => false,
            };
            if !receiver_matches {
                let actual = pyrust_core::builtin_type_name(receiver);
                return Err(pyrust_core::type_err!(
                    "descriptor '{method}' for '{owner_display}' objects doesn't apply to a '{actual}' object"
                ));
            }
            return self.call_function_expanded(callable, args).map(Some);
        }

        if let Some((name, receiver)) = pyrust_builtins::bound_method::as_bound_method(function) {
            if let Some(desc) = pyrust_builtins::bound_method::target_descriptor(function) {
                let mut call_args = Vec::with_capacity(args.len() + 1);
                call_args.push(ExpandedCallArg {
                    name: None,
                    value: receiver,
                });
                call_args.extend(args.iter().cloned());
                return self
                    .call_function_expanded(Value::builtin_function(desc), &call_args)
                    .map(Some);
            }
            return self
                .call_captured_bound_method_dispatch(name, receiver, args)
                .map(Some);
        }

        if let Some((property, kind)) = pyrust_builtins::property::as_property_method(function) {
            if args.iter().any(|arg| arg.name.is_some()) {
                return Err(pyrust_core::type_err!(
                    "this method takes no keyword arguments"
                ));
            }
            let positional = args.iter().map(|arg| arg.value.clone()).collect::<Vec<_>>();
            return dispatch_property_method(self, &property, kind, &positional).map(Some);
        }

        if pyrust_builtins::property::property_partial_slot(function)
            .is_some_and(|slot| slot.is_some())
        {
            let (fget, fset, fdel, slot) =
                pyrust_builtins::property::with_property(function, |state| {
                    (
                        Rc::clone(&state.fget),
                        Rc::clone(&state.fset),
                        Rc::clone(&state.fdel),
                        state.partial_slot.expect("guard ensured Some"),
                    )
                })
                .expect("guard ensured property");
            let accessor_name = match slot {
                0 => "property.getter",
                1 => "property.setter",
                _ => "property.deleter",
            };
            if args.iter().any(|arg| arg.name.is_some()) {
                return Err(pyrust_core::type_err!(
                    "{accessor_name}() takes no keyword arguments"
                ));
            }
            if args.len() != 1 {
                return Err(pyrust_core::type_err!(
                    "{accessor_name}() takes exactly one argument ({} given)",
                    args.len()
                ));
            }
            let replacement = args[0].value.clone();
            let (fget, fset, fdel) = match slot {
                0 => (replacement, (*fset).clone(), (*fdel).clone()),
                1 => ((*fget).clone(), replacement, (*fdel).clone()),
                2 => ((*fget).clone(), (*fset).clone(), replacement),
                _ => unreachable!(),
            };
            return Ok(Some(pyrust_builtins::property::property(fget, fset, fdel)));
        }

        if let Some(function) = pyrust_builtins::classmethod::as_class_method_get_binder(function) {
            let instance = args
                .first()
                .map(|arg| arg.value.clone())
                .unwrap_or_else(Value::none);
            let owner = args
                .get(1)
                .map(|arg| arg.value.clone())
                .unwrap_or_else(Value::none);
            if instance.is_none() && owner.is_none() {
                return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
            }
            let value = match owner.kind() {
                ValueKind::PyClass(class) => Value::class_bound_method(function, Rc::clone(class)),
                _ => Value::user_function(function),
            };
            return Ok(Some(value));
        }

        if let Some(function) = pyrust_builtins::classmethod::as_static_method_get_binder(function)
        {
            let instance = args
                .first()
                .map(|arg| arg.value.clone())
                .unwrap_or_else(Value::none);
            let owner = args
                .get(1)
                .map(|arg| arg.value.clone())
                .unwrap_or_else(Value::none);
            if instance.is_none() && owner.is_none() {
                return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
            }
            let value = if let Some(inner) = function.wrapped_func.as_ref() {
                Value::user_function(Rc::clone(inner))
            } else {
                Value::with_function_kind(function, pyrust_core::UserFunctionKind::Regular)
            };
            return Ok(Some(value));
        }

        // `staticmethod` objects are callable since CPython 3.10 (issue
        // #3816): `staticmethod(len)("ab")` calls the wrapped callable.
        if let Some(wrapped) = pyrust_builtins::classmethod::as_static_method_any(function) {
            return self.call_function_expanded(wrapped, args).map(Some);
        }

        if let Some((attribute, class_name)) =
            pyrust_builtins::numeric_attrs_descriptor::as_method_descriptor(function)
        {
            if args.iter().any(|arg| arg.name.is_some()) {
                return Err(pyrust_core::type_err!(
                    "{class_name}.{attribute}() takes no keyword arguments"
                ));
            }
            let Some(receiver) = args.first() else {
                return Err(pyrust_core::descriptor_needs_arg!(
                    attribute, class_name, method
                ));
            };
            let method = self.get_attr(&receiver.value, attribute)?;
            return self.call_function_expanded(method, &args[1..]).map(Some);
        }

        if let Some(origin) = pyrust_builtins::generic_alias::as_generic_alias_origin(function) {
            let result = self.call_function_expanded(origin, args)?;
            // CPython's `ga_call` records the alias as `__orig_class__`,
            // ignoring AttributeError / TypeError. Native values (`list[int]()`)
            // carry no instance dict, so only instances are attempted.
            if matches!(result.kind(), ValueKind::PyInstance(_))
                && let Err(error) =
                    self.assign_attr(result.clone(), "__orig_class__", function.clone())
                && !error.class_name_is("AttributeError")
                && !error.class_name_is("TypeError")
            {
                return Err(error);
            }
            return Ok(Some(result));
        }

        Ok(None)
    }

    /// Dispatch a value already proven to be `BuiltinFunction`.
    ///
    /// Native descriptor adapters call this directly so their wrapped
    /// function does not re-enter generic callable classification. Plain
    /// builtin calls use the same body, keeping registry/protocol/unregistered
    /// precedence identical.
    pub(super) fn call_builtin_function_value(
        &mut self,
        function: &Value,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        let ValueKind::BuiltinFunction(name) = function.kind() else {
            unreachable!("builtin function adapter requires BuiltinFunction");
        };
        if let Some(method) = name.strip_prefix("object.")
            && let Some(receiver) = args.first().filter(|arg| arg.name.is_none())
            && native_iterator_class(&receiver.value).is_some()
            && let Some(expected) = native_iterator_object_method_arity(method)
        {
            if args[1..].iter().any(|arg| arg.name.is_some()) {
                // Slot wrappers word it `wrapper __eq__() ...`; `object`'s
                // method descriptors name their owner.
                return Err(
                    if matches!(method, "__sizeof__" | "__dir__" | "__format__") {
                        pyrust_core::type_err!("object.{method}() takes no keyword arguments")
                    } else {
                        pyrust_core::type_err!("wrapper {method}() takes no keyword arguments")
                    },
                );
            }
            if args.len() - 1 != expected {
                return Err(object_method_arity_error(method, expected, args.len() - 1));
            }
        }
        if let Some((type_name, method)) = name.split_once('.')
            && method.starts_with("__")
            && is_protocol_dunder(type_name, method)
            && let Some(receiver_arg) = args.first()
        {
            let receiver = receiver_arg.value.clone();
            let receiver_matches = receiver_arg.name.is_none()
                && !matches!(receiver.kind(), ValueKind::PyInstance(_))
                // Dictionary views have a typed unbound-descriptor adapter
                // that preserves plain-vs-ordered ownership and inherited
                // method policy. Do not bypass it through the generic layout
                // table fast path.
                && pyrust_builtins::dict_views::view_kind(&receiver).is_none()
                && pyrust_core::builtin_layout_type_name(&receiver) == type_name;
            if receiver_matches {
                if args[1..].iter().any(|arg| arg.name.is_some()) {
                    return Err(if is_named_protocol_wrapper(method, type_name) {
                        pyrust_core::type_err!("{type_name}.{method}() takes no keyword arguments")
                    } else {
                        pyrust_core::type_err!("wrapper {method}() takes no keyword arguments")
                    });
                }
                let positional = args[1..]
                    .iter()
                    .filter(|arg| arg.name.is_none())
                    .map(|arg| arg.value.clone())
                    .collect();
                return self.dispatch_builtin_protocol_dunder(method, receiver, positional);
            }
        }

        if let Some(dispatch) = crate::builtin_registry::lookup(name) {
            if self.vm_hooks_flags & VM_HOOK_PROFILE != 0 {
                self.vm_hook_c_call(function)?;
                let res = dispatch(self, args);
                self.vm_hook_c_return_or_exc(function, res.is_ok())?;
                return res;
            }
            return dispatch(self, args);
        }
        self.call_unregistered_builtin_function(function, args)
    }

    /// Dispatch an MRO-resolved built-in `__new__` sentinel.
    ///
    /// Class construction has already classified the callable and prepended
    /// `cls`, so it should not re-run generic descriptor/protocol adaptation.
    /// Keeping the registry lookup here preserves the builtin-method ownership
    /// boundary without adding work to the constructor hot path.
    #[inline]
    pub(super) fn call_builtin_new_value(
        &mut self,
        function: &Value,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        let ValueKind::BuiltinFunction(name) = function.kind() else {
            unreachable!("built-in __new__ adapter requires BuiltinFunction");
        };
        let dispatch = crate::builtin_registry::lookup(name).ok_or_else(|| {
            PyError::runtime(format!(
                "internal: __new__ builtin '{name}' not in registry"
            ))
        })?;
        dispatch(self, args)
    }
}
