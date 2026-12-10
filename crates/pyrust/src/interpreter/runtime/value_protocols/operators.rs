fn sequence_order_len(value: &Value) -> Option<usize> {
    match value.kind() {
        ValueKind::List(items) => Some(items.len()),
        ValueKind::Tuple(items) => Some(items.len()),
        _ => None,
    }
}

fn sequence_order_item(value: &Value, index: usize) -> Option<Value> {
    match value.kind() {
        ValueKind::List(items) => items.get(index).cloned(),
        ValueKind::Tuple(items) => items.get(index).cloned(),
        _ => None,
    }
}

fn sequence_order_length_cmp(a: &Value, b: &Value) -> std::cmp::Ordering {
    sequence_order_len(a)
        .expect("sequence comparison left operand must remain a sequence")
        .cmp(
            &sequence_order_len(b)
                .expect("sequence comparison right operand must remain a sequence"),
        )
}

/// Classify a comparison slot by the Python call headroom it consumes beyond
/// a directly resolved user function.
#[cold]
fn comparison_slot_user_call_cost(slot: &Value) -> Option<usize> {
    match slot.kind() {
        ValueKind::UserFunction(_) => Some(0),
        ValueKind::BuiltinFunction(registry_key) => {
            let registration = crate::builtin_registry::lookup_registration(registry_key);
            if crate::interpreter::canonical_builtin_descriptor_owner_tag(slot, registration)
                .is_some()
            {
                return None;
            }
            registration
                .filter(|entry| {
                    entry.metadata.kind
                        == crate::builtin_registry::BuiltinCallableKind::ModuleFunction
                        && entry.metadata.python_module() == Some("builtins")
                })
                .map(|_| 1)
        }
        ValueKind::BoundMethod { .. }
        | ValueKind::ClassBoundMethod { .. }
        | ValueKind::PyClass(_)
        | ValueKind::PyInstance(_)
        | ValueKind::BuiltinObject { .. } => Some(1),
        _ => None,
    }
}

impl Interpreter {
    /// Try to call a binary dunder method on `left` (named `method`), then on
    /// `right` (named `rmethod`).  Returns `Some(result)` if a dunder was found
    /// and called, or `None` if neither operand has the method.
    ///
    /// Routes both `UserFunction` (pure-Python class methods) and
    /// `BuiltinFunction` (methods defined via `pyrust_module!`'s
    /// `class { … }` block, e.g. `Counter.__add__`) through
    /// `invoke_class_method` so operator-overloading works for both
    /// kinds of class — issue #331.
    pub(super) fn try_dunder_binary(
        &mut self,
        left: &Value,
        right: &Value,
        method: &str,
        rmethod: &str,
    ) -> Option<Result<Value>> {
        self.try_dunder_binary_inner(left, right, method, rmethod, false, false)
    }

    /// [`Self::try_dunder_binary`] that, with `skip_forward`, treats the left
    /// operand's forward slot as having already returned `NotImplemented`
    /// (a user-dunder inline-cache hit dispatched it, #3572).  Every other
    /// step of the chain is unchanged.
    #[inline]
    pub(super) fn try_dunder_binary_from(
        &mut self,
        left: &Value,
        right: &Value,
        method: &str,
        rmethod: &str,
        skip_forward: bool,
    ) -> Option<Result<Value>> {
        self.try_dunder_binary_inner(left, right, method, rmethod, false, skip_forward)
    }

    /// Comparison-only dispatch used by callback-capable container scans.
    pub(super) fn try_comparison_dunder_binary(
        &mut self,
        left: &Value,
        right: &Value,
        method: &str,
        rmethod: &str,
    ) -> Option<Result<Value>> {
        self.try_dunder_binary_inner(left, right, method, rmethod, true, false)
    }

    /// Run `owner`'s own `method` comparison slot (e.g. `__eq__`) against
    /// `other`.  `None` when `owner` is not an instance or has no such slot;
    /// the slot's result may be `NotImplemented`.  One step of CPython's
    /// `do_richcompare`, for callers that order the sides themselves.
    pub(super) fn call_comparison_slot(
        &mut self,
        owner: &Value,
        other: &Value,
        method: &str,
        comparison_callback: bool,
    ) -> Option<Result<Value>> {
        let ValueKind::PyInstance(inst) = owner.kind() else {
            return None;
        };
        if method == "__ne__" {
            // `__ne__ = object.__ne__` (or none of its own) negates the
            // owner's `__eq__`; a user `__ne__` is dispatched directly.
            return self.pyinstance_ne_step(owner, other);
        }
        let class = Rc::clone(&inst.borrow().class);
        let slot = lookup_class_attr(&class, method)?;
        self.dispatch_binary_slot(slot, owner, inst, other, comparison_callback)
    }

    fn try_dunder_binary_inner(
        &mut self,
        left: &Value,
        right: &Value,
        method: &str,
        rmethod: &str,
        comparison_callback: bool,
        skip_forward: bool,
    ) -> Option<Result<Value>> {
        // Subtype priority mirrors two CPython dispatch paths:
        //
        // - `binary_op1` gives a proper RHS subtype's reflected arithmetic
        //   slot priority only when its resolved slot differs from the LHS
        //   slot (`slotw != slotv`).
        // - `do_richcompare` gives a proper RHS subtype's swapped comparison
        //   (`__gt__` for `<`, `__eq__` for `==`, and so on) priority whenever
        //   that method resolves, including when it is inherited unchanged.
        //
        // In both cases the priority call may return NotImplemented, after
        // which the ordinary LHS-first chain resumes without calling the RHS
        // slot twice.
        let reflected_arithmetic = rmethod.starts_with("__r");
        // Keep the existing arithmetic hot path to one prefix check: the
        // richer method-pair classification is needed only for comparisons.
        let comparison_reflection = !reflected_arithmetic
            && matches!(
                (method, rmethod),
                ("__eq__", "__eq__")
                    | ("__lt__", "__gt__")
                    | ("__le__", "__ge__")
                    | ("__gt__", "__lt__")
                    | ("__ge__", "__le__")
            );
        let right_has_subtype_priority = (reflected_arithmetic || comparison_reflection) && {
            if let (ValueKind::PyInstance(li), ValueKind::PyInstance(ri)) =
                (left.kind(), right.kind())
            {
                let lc = Rc::clone(&li.borrow().class);
                let rc_class = Rc::clone(&ri.borrow().class);
                if !Rc::ptr_eq(&lc, &rc_class) && class_is_subclass_of(&rc_class, &lc) {
                    let right_slot = lookup_class_attr(&rc_class, rmethod).filter(|m| {
                        !super::expressions::is_inherited_sequence_binary_slot(
                            &rc_class, rmethod, m,
                        )
                    });
                    let left_slot = lookup_class_attr(&lc, rmethod).filter(|m| {
                        !super::expressions::is_inherited_sequence_binary_slot(&lc, rmethod, m)
                    });
                    right_slot.is_some() && (comparison_reflection || right_slot != left_slot)
                } else {
                    false
                }
            } else {
                false
            }
        };

        if right_has_subtype_priority && let ValueKind::PyInstance(inst) = right.kind() {
            let class = Rc::clone(&inst.borrow().class);
            if let Some(m) = lookup_class_attr(&class, rmethod)
                && !super::expressions::is_inherited_sequence_binary_slot(&class, rmethod, &m)
            {
                match self.dispatch_binary_slot(m, right, inst, left, comparison_callback) {
                    Some(Ok(v)) if is_not_implemented(&v) => {}
                    Some(result) => return Some(result),
                    None => {}
                }
            }
        }

        if skip_forward && matches!(left.kind(), ValueKind::PyInstance(_)) {
            // The forward slot already ran and returned NotImplemented.
        } else if let ValueKind::PyInstance(inst) = left.kind() {
            let class = Rc::clone(&inst.borrow().class);
            if let Some(m) = lookup_class_attr(&class, method)
                && !super::expressions::is_inherited_sequence_binary_slot(&class, method, &m)
            {
                match self.dispatch_binary_slot(m, left, inst, right, comparison_callback) {
                    Some(Ok(v)) if is_not_implemented(&v) => {}
                    Some(result) => return Some(result),
                    None => {}
                }
            }
        } else if let ValueKind::PyClass(cls) = left.kind()
            && let Some(m_res) = crate::interpreter::metaclass_dunder_for_call(cls, method)
        {
            match m_res {
                Err(e) => return Some(Err(e)),
                Ok(m) => {
                    let arg = ExpandedCallArg {
                        name: None,
                        value: right.clone(),
                    };
                    match invoke_class_method(self, m, left.clone(), &[arg]) {
                        Ok(v) if is_not_implemented(&v) => {}
                        result => return Some(result),
                    }
                }
            }
        }

        // Same-type skip (mirrors CPython `binary_op1`): when the forward slot
        // already ran and returned NotImplemented, and both operands are the
        // *same* type, CPython sets the reflected slot `slotw` to NULL because
        // it would be identical to the forward slot already tried — so the
        // reflected method is not called and the op falls through to TypeError.
        // Scoped to reflected arithmetic slots (`__r*`): comparison reflected
        // ops (`__gt__`, `__ge__`, …) do not start with `__r`, and CPython
        // *does* try both sides for same-type comparisons, so they must stay
        // unaffected.  See issue #2092.
        let same_type_reflected_arith = reflected_arithmetic
            && matches!(
                (left.kind(), right.kind()),
                (ValueKind::PyInstance(li), ValueKind::PyInstance(ri))
                    if Rc::ptr_eq(&li.borrow().class, &ri.borrow().class)
            );
        if !right_has_subtype_priority && !same_type_reflected_arith {
            if let ValueKind::PyInstance(inst) = right.kind() {
                let class = Rc::clone(&inst.borrow().class);
                if let Some(m) = lookup_class_attr(&class, rmethod)
                    && !super::expressions::is_inherited_sequence_binary_slot(&class, rmethod, &m)
                {
                    match self.dispatch_binary_slot(m, right, inst, left, comparison_callback) {
                        Some(Ok(v)) if is_not_implemented(&v) => {}
                        Some(result) => return Some(result),
                        None => {}
                    }
                }
            } else if let ValueKind::PyClass(cls) = right.kind()
                && let Some(m_res) = crate::interpreter::metaclass_dunder_for_call(cls, rmethod)
            {
                match m_res {
                    Err(e) => return Some(Err(e)),
                    Ok(m) => {
                        let arg = ExpandedCallArg {
                            name: None,
                            value: left.clone(),
                        };
                        match invoke_class_method(self, m, right.clone(), &[arg]) {
                            Ok(v) if is_not_implemented(&v) => {}
                            result => return Some(result),
                        }
                    }
                }
            }
        }
        None
    }

    /// Evaluate one operand's `__ne__` step in CPython's `do_richcompare(Py_NE)`
    /// for a `PyInstance` `owner` against `other` (issue #2648).
    ///
    /// Returns:
    /// - `Some(Ok(v))` — the step produced a definitive (non-NotImplemented)
    ///   result `v` (the caller returns it);
    /// - `Some(Err(..))` — the slot raised;
    /// - `None` — the step yielded NotImplemented, so the caller should try the
    ///   next step (reflected operand, then identity).
    ///
    /// A *user-defined* `__ne__` is dispatched directly.  The inherited default
    /// (`object.__ne__`) is `not owner.__eq__(other)` *single-sided*: it negates
    /// only `owner`'s own `__eq__` (not the full `==`, which would also try the
    /// reflected `__eq__`), and stays NotImplemented when that `__eq__` is
    /// NotImplemented.  Verified against python3.12 `object.__ne__`.
    pub(super) fn pyinstance_ne_step(
        &mut self,
        owner: &Value,
        other: &Value,
    ) -> Option<Result<Value>> {
        let ValueKind::PyInstance(inst) = owner.kind() else {
            return None;
        };
        let class = Rc::clone(&inst.borrow().class);
        // User-defined `__ne__` wins outright.
        if lookup_class_attr(&class, "__ne__")
            .as_ref()
            .is_some_and(|method| {
                !crate::interpreter::value_is_canonical_slot(
                    method,
                    crate::interpreter::CanonicalSlot::ObjectNe,
                )
            })
        {
            let m = lookup_class_attr(&class, "__ne__")?;
            return match self.dispatch_binary_slot(m, owner, inst, other, false) {
                Some(Ok(v)) if is_not_implemented(&v) => None,
                other => other,
            };
        }
        // Default `object.__ne__`: negate `owner.__eq__(other)` single-sided.
        let eq = lookup_class_attr(&class, "__eq__")?;
        match self.dispatch_binary_slot(eq, owner, inst, other, false) {
            Some(Ok(v)) if is_not_implemented(&v) => None,
            Some(Ok(v)) => Some(
                self.truthy_value(&v)
                    .map(|is_truthy| Value::bool_(!is_truthy)),
            ),
            other => other,
        }
    }

    /// Dispatch a resolved binary-operator slot `m` (the value of e.g.
    /// `type(owner).__add__`) found on `owner` (a `PyInstance` backed by `inst`)
    /// with `other` as the single operand argument.
    ///
    /// Returns:
    /// - `Some(Ok(v))` when the slot was invoked (the result may be
    ///   `NotImplemented`, which the caller treats as "try the next slot");
    /// - `Some(Err(..))` when the slot raised, OR when the slot exists but is
    ///   *non-callable* (issue #2055: `__add__ = 5` → `TypeError: 'int' object
    ///   is not callable`);
    /// - `None` is never returned (the slot was already found by the caller);
    ///   it is kept in the signature only so callers read uniformly.
    fn dispatch_binary_slot(
        &mut self,
        m: Value,
        owner: &Value,
        inst: &Rc<RefCell<PyInstance>>,
        other: &Value,
        comparison_callback: bool,
    ) -> Option<Result<Value>> {
        if !slot_is_dispatchable(&m) {
            return Some(Err(PyError::named(
                "TypeError",
                format!(
                    "'{}' object is not callable",
                    pyrust_core::error_type_name(&m)
                ),
            )));
        }
        // BuiltinFunction dunders (e.g. `int.__radd__`) operate on the backing
        // primitive value.  Pass the coerced value so `eval_binary` inside the
        // dunder doesn't re-dispatch to the same method on the still-wrapped
        // PyInstance (infinite loop).
        let self_val = if is_primitive_builtin_slot(&m) {
            coerce_numeric(owner)
        } else {
            Value::py_instance(Rc::clone(inst))
        };
        let arg = ExpandedCallArg {
            name: None,
            value: other.clone(),
        };
        if comparison_callback && let Some(additional_cost) = comparison_slot_user_call_cost(&m) {
            if let Err(error) = self.guard_comparison_user_call(additional_cost) {
                return Some(Err(error));
            }
            self.note_comparison_dispatch();
        }
        Some(invoke_class_method(self, m, self_val, &[arg]))
    }

    /// Try to call a unary dunder method on a PyInstance.  Routes both
    /// `UserFunction` and `BuiltinFunction` class methods through
    /// `invoke_class_method` — same parity with `try_dunder_binary`.
    pub(crate) fn try_dunder_unary(&mut self, val: &Value, method: &str) -> Option<Result<Value>> {
        if let ValueKind::PyInstance(inst) = val.kind() {
            let class = Rc::clone(&inst.borrow().class);
            if let Some(m) = lookup_class_attr(&class, method) {
                // Issue #2055: a slot that exists but is non-callable
                // (`__neg__ = 5`) raises `TypeError: 'int' object is not
                // callable`, matching CPython, rather than silently skipping.
                if !slot_is_dispatchable(&m) {
                    return Some(Err(PyError::named(
                        "TypeError",
                        format!(
                            "'{}' object is not callable",
                            pyrust_core::error_type_name(&m)
                        ),
                    )));
                }
                // BuiltinFunction dunders operate on the backing primitive value;
                // pass the coerced value so they don't reject the PyInstance wrapper.
                let self_val = if is_primitive_builtin_slot(&m) {
                    coerce_numeric(val)
                } else {
                    Value::py_instance(Rc::clone(inst))
                };
                return Some(invoke_class_method(self, m, self_val, &[]));
            }
        }
        None
    }

    /// Three-way ordering comparison that dispatches `__lt__` / `__gt__` on
    /// user instances before falling back to `compare_values` for primitives.
    ///
    /// Used by `sorted()` and `min()` — always tries `__lt__` first,
    /// matching CPython's `Py_LT`-primary reduction for those builtins.
    /// For `max()` call `richcmp_order_gt` instead, which mirrors CPython's
    /// `Py_GT`-primary reduction and emits `'>' not supported` on error.
    ///
    /// Algorithm:
    /// 1. If neither operand is a `PyInstance`, delegate to `compare_values`
    ///    (fast primitive path — zero overhead for the common int/str case).
    /// 2. Try `a < b` via `__lt__` on `a` / `__gt__` on `b`.  If truthy →
    ///    `Less`.
    /// 3. If step 2 returned falsy, try `b < a` to distinguish `Equal` from
    ///    `Greater`.
    /// 4. If no dunder was found, fall through to `compare_values` (which
    ///    raises `TypeError: '<' not supported …`, matching CPython `min` /
    ///    `sorted` behaviour).
    pub(crate) fn richcmp_order(&mut self, a: &Value, b: &Value) -> Result<std::cmp::Ordering> {
        use std::cmp::Ordering;

        // Fast path: neither operand is a user instance.
        if !matches!(a.kind(), ValueKind::PyInstance(_))
            && !matches!(b.kind(), ValueKind::PyInstance(_))
        {
            if let Some(sequence_result) = self.richcmp_sequence_order(a, b, false) {
                return sequence_result;
            }
            let primitive_result = compare_values(a, b);
            if primitive_result.is_ok() {
                return primitive_result;
            }
            // A concrete list/tuple can contain a user instance at any depth.
            // `compare_values` deliberately remains interpreter-free, so it
            // reports TypeError when it reaches such an element.  Retry only
            // that failed sequence case through the interpreter-aware
            // lexicographic path.  Successful primitive comparisons above
            // retain their existing one-pass fast path.
            if matches!(
                &primitive_result,
                Err(err) if matches!(err.kind(), pyrust_core::PyErrorKind::Named(class, _) if class.as_ref() == "TypeError")
            ) && let Some(sequence_result) = self.richcmp_sequence_order(a, b, false)
            {
                return sequence_result;
            }
            return primitive_result;
        }

        // Issue #1934/#1939: a builtin-subclass operand (int/float/str/bytes/
        // list/tuple/… subclass) with no user comparison override inherits the
        // base type's ordering, so `min`/`max`/`sorted` must compare via the
        // backing value (`min(F(1.0), F(2.0))`, `sorted([L([2]), [1]])`).
        // Coerce each side to its backing when the subclass doesn't override
        // `__lt__`/`__gt__`/`__le__`/`__ge__`, then recurse so the primitive
        // fast path runs.  A genuine user comparison dunder is left intact and
        // dispatched below.
        const ORDER_OVERRIDES: &[&str] = &["__lt__", "__gt__", "__le__", "__ge__"];
        let a_b = coerce_subclass_backing(a, ORDER_OVERRIDES);
        let b_b = coerce_subclass_backing(b, ORDER_OVERRIDES);
        if a_b.is_some() || b_b.is_some() {
            let a_c = a_b.unwrap_or_else(|| a.clone());
            let b_c = b_b.unwrap_or_else(|| b.clone());
            return self.richcmp_order(&a_c, &b_c);
        }

        // Try a < b (dispatches __lt__ on a, then __gt__ on b).
        match self.try_dunder_binary(a, b, "__lt__", "__gt__") {
            Some(Ok(v)) => {
                let lt = self.truthy_value(&v)?;
                if lt {
                    return Ok(Ordering::Less);
                }
                // a is not less than b; try b < a to tell Equal from Greater.
                match self.try_dunder_binary(b, a, "__lt__", "__gt__") {
                    Some(Ok(v2)) => Ok(if self.truthy_value(&v2)? {
                        Ordering::Greater
                    } else {
                        Ordering::Equal
                    }),
                    Some(Err(e)) => Err(e),
                    // No reverse dunder found: incomparable pair — raise
                    // TypeError just as CPython does for these builtins.
                    None => compare_values(a, b),
                }
            }
            Some(Err(e)) => Err(e),
            // No __lt__/__gt__ on either operand; fall through to primitive
            // comparison, which raises TypeError for incomparable instance
            // pairs — matches CPython's behaviour when no comparison dunder
            // is defined.
            None => compare_values(a, b),
        }
    }

    /// Three-way ordering comparison for `max()` — tries `__gt__` first,
    /// matching CPython's `Py_GT`-primary reduction for `max`.
    ///
    /// Emits `TypeError: '>' not supported …` (not `'<'`) when no comparison
    /// dunder is found, matching CPython 3.12 parity for `max()`.
    ///
    /// Algorithm mirrors `richcmp_order` but with primary/reflected dunders
    /// swapped and the fallback error using `>` instead of `<`.
    pub(crate) fn richcmp_order_gt(&mut self, a: &Value, b: &Value) -> Result<std::cmp::Ordering> {
        use std::cmp::Ordering;

        // Fast path: neither operand is a user instance.
        if !matches!(a.kind(), ValueKind::PyInstance(_))
            && !matches!(b.kind(), ValueKind::PyInstance(_))
        {
            if let Some(sequence_result) = self.richcmp_sequence_order(a, b, true) {
                return sequence_result;
            }
            let primitive_result = compare_values_with_op(a, b, ">");
            if primitive_result.is_ok() {
                return primitive_result;
            }
            if matches!(
                &primitive_result,
                Err(err) if matches!(err.kind(), pyrust_core::PyErrorKind::Named(class, _) if class.as_ref() == "TypeError")
            ) && let Some(sequence_result) = self.richcmp_sequence_order(a, b, true)
            {
                return sequence_result;
            }
            return primitive_result;
        }

        // Issue #1934/#1939: coerce builtin-subclass operands to their backing
        // (mirrors `richcmp_order`) so `max(...)` over subclass elements
        // compares via the inherited base-type ordering.
        const ORDER_OVERRIDES: &[&str] = &["__lt__", "__gt__", "__le__", "__ge__"];
        let a_b = coerce_subclass_backing(a, ORDER_OVERRIDES);
        let b_b = coerce_subclass_backing(b, ORDER_OVERRIDES);
        if a_b.is_some() || b_b.is_some() {
            let a_c = a_b.unwrap_or_else(|| a.clone());
            let b_c = b_b.unwrap_or_else(|| b.clone());
            return self.richcmp_order_gt(&a_c, &b_c);
        }

        // Try a > b (dispatches __gt__ on a, then __lt__ on b).
        match self.try_dunder_binary(a, b, "__gt__", "__lt__") {
            Some(Ok(v)) => {
                let gt = self.truthy_value(&v)?;
                if gt {
                    return Ok(Ordering::Greater);
                }
                // a is not greater than b; try b > a to tell Equal from Less.
                match self.try_dunder_binary(b, a, "__gt__", "__lt__") {
                    Some(Ok(v2)) => Ok(if self.truthy_value(&v2)? {
                        Ordering::Less
                    } else {
                        Ordering::Equal
                    }),
                    Some(Err(e)) => Err(e),
                    // No reverse dunder found: incomparable pair — raise
                    // TypeError just as CPython does for max().
                    None => Err(pyrust_core::type_err!(
                        "'>' not supported between instances of '{}' and '{}'",
                        pyrust_core::error_type_name(a),
                        pyrust_core::error_type_name(b),
                    )),
                }
            }
            Some(Err(e)) => Err(e),
            // No __gt__/__lt__ on either operand; emit '>' error matching
            // CPython's max() TypeError wording.
            None => Err(pyrust_core::type_err!(
                "'>' not supported between instances of '{}' and '{}'",
                pyrust_core::error_type_name(a),
                pyrust_core::error_type_name(b),
            )),
        }
    }

    /// Interpreter-aware lexicographic ordering for concrete list/tuple pairs.
    ///
    /// CPython tests each pair for identity-aware equality before applying the
    /// requested ordering op to the first unequal pair. Current elements are
    /// cloned one at a time so callback replacement of a later edge is live.
    fn richcmp_sequence_order(
        &mut self,
        a: &Value,
        b: &Value,
        greater_primary: bool,
    ) -> Option<Result<std::cmp::Ordering>> {
        let (left_len, right_len) = match (a.kind(), b.kind()) {
            (ValueKind::List(left), ValueKind::List(right)) => (left.len(), right.len()),
            (ValueKind::Tuple(left), ValueKind::Tuple(right)) => (left.len(), right.len()),
            _ => return None,
        };

        Some(self.with_comparison_order_pair(a, b, |interp| {
            for index in 0..left_len.min(right_len) {
                let Some(left_item) = sequence_order_item(a, index) else {
                    return Ok(sequence_order_length_cmp(a, b));
                };
                let Some(right_item) = sequence_order_item(b, index) else {
                    return Ok(sequence_order_length_cmp(a, b));
                };
                if interp.values_richcompare_eq(&left_item, &right_item)? {
                    continue;
                }
                return if greater_primary {
                    interp.richcmp_order_gt(&left_item, &right_item)
                } else {
                    interp.richcmp_order(&left_item, &right_item)
                };
            }
            Ok(sequence_order_length_cmp(a, b))
        }))
    }
}

/// The dispatch facts a user-dunder inline cache (#3572) may record for one
/// `lhs <op> rhs` (or `lhs[rhs]`) observation.
pub(crate) struct OperatorDunderPlan {
    /// The left operand's class.
    pub(crate) class: Rc<RefCell<pyrust_core::PyClass>>,
    /// The right operand's class when it is a Python-class instance (`None`
    /// for any other right operand, and for a subscript).
    pub(crate) rhs_class: Option<Rc<RefCell<pyrust_core::PyClass>>>,
    /// The forward dunder, a `Regular` Python function.
    pub(crate) function: Rc<pyrust_core::UserFunction>,
}

/// Typed inline-cache plan for `BinOp` / `GetItem` on a `PyInstance` (#3572,
/// #3633, #4075).
pub(crate) enum OperatorCachePlan {
    /// Forward `Regular` Python dunder executed on the call trampoline.
    UserDunder(OperatorDunderPlan),
    /// Forward native `MethodDescriptor` comparison dunder (`==`, `!=`, `<`,
    /// `<=`, `>`, `>=`) dispatched directly to its registry entry (#4075).
    NativeComparison {
        class: Rc<RefCell<pyrust_core::PyClass>>,
        rhs_class: Option<Rc<RefCell<pyrust_core::PyClass>>>,
        registration: &'static crate::builtin_registry::BuiltinReg,
    },
    /// Exact `collections.defaultdict` (or unoverridden subclass) `GetItem`.
    DefaultDictGetItem {
        class: Rc<RefCell<pyrust_core::PyClass>>,
    },
}

/// Whether `op` is one of the six rich-comparison binary operators eligible
/// for [`OperatorCachePlan::NativeComparison`] (#4075).
#[inline]
fn is_comparison_binary_op(op: crate::ast::BinaryOp) -> bool {
    use crate::ast::BinaryOp;
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
    )
}

/// The forward dunder `eval_binary` tries first on a plain-instance left
/// operand for `op`, or `None` for an operator that never dispatches one.
fn operator_forward_dunder_name(op: crate::ast::BinaryOp) -> Option<&'static str> {
    use crate::ast::BinaryOp;
    Some(match op {
        BinaryOp::Add => "__add__",
        BinaryOp::Sub => "__sub__",
        BinaryOp::Mul => "__mul__",
        BinaryOp::MatMul => "__matmul__",
        BinaryOp::Div => "__truediv__",
        BinaryOp::FloorDiv => "__floordiv__",
        BinaryOp::Mod => "__mod__",
        BinaryOp::Pow => "__pow__",
        BinaryOp::BitAnd => "__and__",
        BinaryOp::BitOr => "__or__",
        BinaryOp::BitXor => "__xor__",
        BinaryOp::LShift => "__lshift__",
        BinaryOp::RShift => "__rshift__",
        BinaryOp::Eq => "__eq__",
        BinaryOp::Ne => "__ne__",
        BinaryOp::Lt => "__lt__",
        BinaryOp::Le => "__le__",
        BinaryOp::Gt => "__gt__",
        BinaryOp::Ge => "__ge__",
        BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::In
        | BinaryOp::NotIn
        | BinaryOp::Is
        | BinaryOp::IsNot => return None,
    })
}

/// Whether `lhs <op> rhs` (`op` is `None` for the subscript `lhs[rhs]`)
/// provably starts by calling one `Regular` Python function as
/// `function(lhs, rhs)`, the left operand's class's forward dunder, and if so
/// which (#3572).
///
/// That holds exactly when:
///
/// - the left operand is a Python-class instance with no built-in storage
///   (no `str %`, sequence-repeat, backing-value or `deque` path runs before
///   the dunder) and, for a subscript, not a `type` alias;
/// - for a binary operator, the right operand is not an instance of a proper
///   subclass of the left operand's class (CPython's reflected-subclass
///   priority, `binary_op1` / `do_richcompare`), nor a built-in object
///   (`mappingproxy` operands are unwrapped before `==`, `!=` and `|`); for a
///   subscript it is not a built-in object (a `slice` object is routed
///   through slicing first);
/// - the dunder resolves through the class MRO to a `Regular` Python
///   function (for `!=`, the class's own `__ne__`, never the `__eq__`
///   derivation of `object.__ne__`).
///
/// Everything after that dunder returns `NotImplemented` is
/// `eval_binary_after_forward_not_implemented`'s job.
pub(crate) fn operator_dunder_cache_plan(
    lhs: &Value,
    rhs: &Value,
    op: Option<crate::ast::BinaryOp>,
) -> Option<OperatorCachePlan> {
    let class = Rc::clone(&lhs.as_some()?.as_py_instance_rc()?.borrow().class);
    if rhs.is_unset() || rhs.is_builtin_object() {
        return None;
    }
    if op.is_none() && super::is_unoverridden_defaultdict_getitem_class(&class) {
        return Some(OperatorCachePlan::DefaultDictGetItem { class });
    }
    if builtin_data_backing(lhs).is_some() || crate::interpreter::is_deque_value(lhs) {
        return None;
    }
    let (method, rhs_class) = match op {
        None => {
            if super::is_type_alias_class(&class) {
                return None;
            }
            ("__getitem__", None)
        }
        Some(op) => {
            let method = operator_forward_dunder_name(op)?;
            let rhs_class = match rhs.as_py_instance_rc() {
                Some(rhs_inst) => {
                    let rhs_class = Rc::clone(&rhs_inst.borrow().class);
                    if !Rc::ptr_eq(&rhs_class, &class) && class_is_subclass_of(&rhs_class, &class) {
                        return None;
                    }
                    Some(rhs_class)
                }
                None => None,
            };
            (method, rhs_class)
        }
    };
    let slot = lookup_class_attr(&class, method)?;
    match slot.kind() {
        ValueKind::UserFunction(function)
            if matches!(function.kind, pyrust_core::UserFunctionKind::Regular) =>
        {
            Some(OperatorCachePlan::UserDunder(OperatorDunderPlan {
                class,
                rhs_class,
                function: Rc::clone(function),
            }))
        }
        ValueKind::BuiltinFunction(_) if op.is_some_and(is_comparison_binary_op) => {
            if op == Some(crate::ast::BinaryOp::Ne)
                && crate::interpreter::value_is_canonical_slot(
                    &slot,
                    crate::interpreter::CanonicalSlot::ObjectNe,
                )
            {
                return None;
            }
            let registration = super::DirectNativeMethod::resolve_next_registration(&slot)?;
            Some(OperatorCachePlan::NativeComparison {
                class,
                rhs_class,
                registration,
            })
        }
        _ => None,
    }
}

/// Whether `lhs[idx] = val` can take the cached `collections.defaultdict`
/// `SetItem` fast path (#3633).
pub(crate) fn defaultdict_setitem_cache_plan(
    lhs: &Value,
) -> Option<Rc<RefCell<pyrust_core::PyClass>>> {
    let class = Rc::clone(&lhs.as_some()?.as_py_instance_rc()?.borrow().class);
    super::is_unoverridden_defaultdict_setitem_class(&class).then_some(class)
}
