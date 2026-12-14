impl Interpreter {
    #[inline]
    pub(crate) fn eval_binary(&mut self, left: Value, op: BinaryOp, right: Value) -> Result<Value> {
        self.eval_binary_impl(left, op, right, false)
    }

    /// Finish `left <op> right` after the left operand's forward dunder
    /// already ran and returned `NotImplemented` (#3572).
    ///
    /// Only reached from a user-dunder inline-cache hit, whose fill policy
    /// guarantees that the forward dunder is the first slot the full dispatch
    /// would call: the right operand is not an instance of a proper subclass
    /// of the left operand's class (no reflected-subclass priority), and for
    /// `!=` the left operand's class defines its own `__ne__`.  So the rest of
    /// the chain — the reflected dunder, then the operator's built-in
    /// fallback or `TypeError` — runs exactly as it would have, without
    /// calling the forward dunder a second time.
    #[cold]
    #[inline(never)]
    pub(crate) fn eval_binary_after_forward_not_implemented(
        &mut self,
        left: Value,
        op: BinaryOp,
        right: Value,
    ) -> Result<Value> {
        self.eval_binary_impl(left, op, right, true)
    }

    fn eval_binary_impl(
        &mut self,
        left: Value,
        op: BinaryOp,
        right: Value,
        skip_forward: bool,
    ) -> Result<Value> {
        match op {
            BinaryOp::Add => {
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__add__", "__radd__", skip_forward)
                {
                    return r;
                }
                self.add(left, right)
            }
            BinaryOp::Sub => {
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__sub__", "__rsub__", skip_forward)
                {
                    return r;
                }
                if let Some(r) = set_binary_op(self, &left, &right, SetOp::Sub, "-") {
                    return r;
                }
                self.sub(left, right)
            }
            BinaryOp::Mul => {
                // Fast path: tagged `str * int` / `int * str` (the common
                // `"x" * n`).  Tagged `Str`/`Int` are never `PyInstance`, so no
                // user `__mul__`/`__rmul__` can apply — skip the dunder dispatch,
                // subclass-backing coercion, and numeric-slot probing entirely.
                match (left.kind(), right.kind()) {
                    (ValueKind::Str(t), ValueKind::Int(n))
                    | (ValueKind::Int(n), ValueKind::Str(t)) => return seq_repeat_str(t, n),
                    _ => {}
                }
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__mul__", "__rmul__", skip_forward)
                {
                    return r;
                }
                // Before raising TypeError, try __index__ on the count operand
                // when one side is a built-in sequence (or sequence subclass,
                // including bytearray and collections.deque). CPython calls
                // PyNumber_AsSsize_t (which invokes __index__) before failing.
                let is_seq = |v: &Value| match v.kind() {
                    ValueKind::Str(_)
                    | ValueKind::List(_)
                    | ValueKind::Tuple(_)
                    | ValueKind::Bytes(_) => true,
                    ValueKind::BuiltinObject { .. } => {
                        pyrust_builtins::bytearray::as_bytearray_snapshot(v).is_some()
                    }
                    ValueKind::PyInstance(_) => {
                        crate::interpreter::is_deque_value(v)
                            || builtin_data_backing(v).is_some_and(|b| {
                                matches!(
                                    b.kind(),
                                    ValueKind::Str(_)
                                        | ValueKind::List(_)
                                        | ValueKind::Tuple(_)
                                        | ValueKind::Bytes(_)
                                ) || pyrust_builtins::bytearray::as_bytearray_snapshot(&b).is_some()
                            })
                    }
                    _ => false,
                };
                let is_py_instance = |v: &Value| matches!(v.kind(), ValueKind::PyInstance(_));
                if is_seq(&left) {
                    if is_py_instance(&right) {
                        let right = self.try_index_for_seq_repeat(right)?;
                        return self.mul(left, right);
                    }
                    return self.mul(left, right);
                }
                if is_seq(&right) && is_py_instance(&left) {
                    let left = self.try_index_for_seq_repeat(left)?;
                    return self.mul(left, right);
                }
                self.mul(left, right)
            }
            BinaryOp::MatMul => {
                if let Some(r) = self.try_dunder_binary_from(
                    &left,
                    &right,
                    "__matmul__",
                    "__rmatmul__",
                    skip_forward,
                ) {
                    return r;
                }
                self.matmul(left, right)
            }
            BinaryOp::Div => {
                if let Some(r) = self.try_dunder_binary_from(
                    &left,
                    &right,
                    "__truediv__",
                    "__rtruediv__",
                    skip_forward,
                ) {
                    return r;
                }
                // Issue #1204: `div` extracts the scalar backing internally and
                // keeps the original operands for the subclass-named TypeError.
                self.div(left, right)
            }
            BinaryOp::FloorDiv => {
                if let Some(r) = self.try_dunder_binary_from(
                    &left,
                    &right,
                    "__floordiv__",
                    "__rfloordiv__",
                    skip_forward,
                ) {
                    return r;
                }
                // Issue #1204: `floor_div` extracts the scalar backing
                // internally and keeps the originals for the TypeError arm.
                self.floor_div(left, right)
            }
            BinaryOp::Mod => {
                // str % args: printf-style formatting (#1393).
                // Must come BEFORE try_dunder_binary so that rhs.__rmod__ is
                // never consulted when lhs is str — CPython's str.__mod__ is
                // never NotImplemented, so the reflected slot must not run
                // (#1472).
                if let Some(fmt) = left.as_str() {
                    return self.str_printf_format(fmt, &right);
                }
                // bytes % args / bytearray % args: PEP 461 printf-style
                // formatting (#1883).  Like str, bytes.__mod__ is never
                // NotImplemented, so this must precede try_dunder_binary so
                // rhs.__rmod__ is not consulted.  bytearray % args returns a
                // bytearray (result type follows the left operand); bytes and
                // bytes subclasses return plain bytes.
                if let ValueKind::Bytes(rc) = left.kind() {
                    return self.bytes_printf_format(rc, &right, false);
                }
                if let Some(data) = pyrust_builtins::bytearray::as_bytearray_snapshot(&left) {
                    return self.bytes_printf_format(&data, &right, true);
                }
                // str / bytes subclasses (`PyInstance` with Str/Bytes backing):
                // if the subclass does NOT override `__mod__` (and we aren't
                // resuming after a forward `NotImplemented`), inherited
                // `str.__mod__` / `bytes.__mod__` never returns NotImplemented,
                // so run printf formatting directly without consulting
                // `rhs.__rmod__` (#1472).  If the subclass DOES override
                // `__mod__`, let `try_dunder_binary_from` dispatch it (matching
                // CPython 3.12).
                if !skip_forward
                    && let ValueKind::PyInstance(inst) = left.kind()
                    && let Some(backing) = builtin_data_backing(&left)
                {
                    let class = Rc::clone(&inst.borrow().class);
                    let owner_kind = crate::interpreter::lookup_class_attr_owner(&class, "__mod__")
                        .and_then(|owner| crate::interpreter::primitive_class_kind(&owner));
                    if let Some(fmt) = backing.as_str()
                        && owner_kind == Some(pyrust_core::CanonicalClassTag::Str)
                    {
                        return self.str_printf_format(fmt, &right);
                    }
                    if let ValueKind::Bytes(rc) = backing.kind()
                        && owner_kind == Some(pyrust_core::CanonicalClassTag::Bytes)
                    {
                        return self.bytes_printf_format(rc, &right, false);
                    }
                }
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__mod__", "__rmod__", skip_forward)
                {
                    return r;
                }
                // Issue #1204: `modulo` extracts the scalar backing internally
                // and keeps the originals for the TypeError arm.
                self.modulo(left, right)
            }
            BinaryOp::Eq => {
                // Issue #2936 / #3019: CPython's `mappingproxy_richcompare`
                // compares the *proxied mapping* (`PyObject_RichCompare(pp->mapping,
                // other, op)`), so dict-backed, class-backed, and object-backed
                // proxies all delegate to their proxied mapping (allowing
                // reflected `__eq__` such as `OrderedDict.__eq__` to run).
                let left = pyrust_builtins::mapping_proxy::proxied_value(&left).unwrap_or(left);
                let right = pyrust_builtins::mapping_proxy::proxied_value(&right).unwrap_or(right);
                // Issue #3751: builtin containers and their subclasses compare
                // through CPython's full `do_richcompare` order, where a
                // subclass `__eq__` answering `NotImplemented` falls back to
                // the other side's native comparison.
                if (left.as_py_instance_rc().is_some() || right.as_py_instance_rc().is_some())
                    && let Some(r) = self.container_richcompare(&left, &right, false, skip_forward)
                {
                    return r;
                }
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__eq__", "__eq__", skip_forward)
                {
                    return r;
                }
                // Containers fall through here: `Value::eq` would call
                // `Rc::ptr_eq` on `PyInstance` elements, missing user
                // `__eq__`.  Route through `values_user_eq` so list /
                // tuple / dict / set element comparison dispatches
                // `__eq__` recursively (issue #436).  The instance `__eq__`
                // chain above already ran and declined, so it is not repeated.
                Ok(Value::bool_(
                    self.values_user_eq_after_dunder(&left, &right)?,
                ))
            }
            BinaryOp::Ne => {
                // Issue #2936 / #3019: as for `Eq`, any `mappingproxy` compares
                // as the mapping it proxies.
                let left = pyrust_builtins::mapping_proxy::proxied_value(&left).unwrap_or(left);
                let right = pyrust_builtins::mapping_proxy::proxied_value(&right).unwrap_or(right);
                // Issue #3751: a builtin container subclass inherits the
                // native `__ne__` (not `not __eq__`) unless it defines its own
                // `__ne__`; run the full `do_richcompare(Py_NE)` order.
                if (left.as_py_instance_rc().is_some() || right.as_py_instance_rc().is_some())
                    && let Some(r) = self.container_richcompare(&left, &right, true, skip_forward)
                {
                    return r;
                }
                // CPython's `slot_tp_richcompare` derives `__ne__` as the logical
                // negation of `__eq__` whenever a class does not define its own
                // `__ne__` (issue #2645).  pyrust resolves the inherited
                // `object.__ne__` instead, which only compares identity and so
                // returns the wrong answer for `a != a` when `a.__eq__` returns
                // `False` (and similar cases).  Only dispatch `__ne__` directly
                // when at least one operand carries a *user-defined* `__ne__`;
                // otherwise fall through to `not (a == b)`, which already runs
                // the full `__eq__` / reflected-`__eq__` / NotImplemented chain.
                if pyinstance_has_user_ne(&left) || pyinstance_has_user_ne(&right) {
                    // At least one operand carries a user-defined `__ne__`, so
                    // mirror CPython's `do_richcompare(Py_NE)` directly rather
                    // than `not __eq__`.  The ordering is: (subtype-priority
                    // reflected,) forward operand's `__ne__`, reflected operand's
                    // `__ne__`, then the identity default `a is not b`.  Each
                    // `__ne__` step (`pyinstance_ne_step`) dispatches a user
                    // `__ne__` outright and treats the inherited default as
                    // `not __eq__` single-sided.  When *both* steps yield
                    // NotImplemented, CPython falls back to identity — NOT to
                    // `not __eq__` (issue #2648): a user `__ne__` returning
                    // NotImplemented must not re-dispatch `__eq__`.
                    let right_first = matches!(
                        (left.kind(), right.kind()),
                        (ValueKind::PyInstance(li), ValueKind::PyInstance(ri))
                            if !Rc::ptr_eq(&li.borrow().class, &ri.borrow().class)
                                && class_is_subclass_of(
                                    &ri.borrow().class,
                                    &li.borrow().class,
                                )
                    );
                    let (first, second) = if right_first {
                        ((&right, &left), (&left, &right))
                    } else {
                        ((&left, &right), (&right, &left))
                    };
                    // A cached forward `__ne__` already returned NotImplemented
                    // (#3572): resume at the reflected step.
                    let forward_done = skip_forward && !right_first;
                    if !forward_done && let Some(r) = self.pyinstance_ne_step(first.0, first.1) {
                        return r;
                    }
                    if let Some(r) = self.pyinstance_ne_step(second.0, second.1) {
                        return r;
                    }
                    return Ok(Value::bool_(!values_are_identical(&left, &right)));
                }
                // No user `__ne__`: mirror CPython's `slot_tp_richcompare`, which
                // derives `__ne__` as `not __eq__`.  Try the user `__eq__` /
                // reflected-`__eq__` chain first and negate its truthiness, so
                // `b != b` honours a custom `__eq__` returning `False` (the
                // `values_user_eq` identity short-circuit below would wrongly
                // report equal for `a is b`).  `values_user_eq` remains the
                // fallback for container element-wise dispatch (issue #436).
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__eq__", "__eq__", false)
                {
                    let result = r?;
                    return Ok(Value::bool_(!self.truthy_value(&result)?));
                }
                Ok(Value::bool_(
                    !self.values_user_eq_after_dunder(&left, &right)?,
                ))
            }
            BinaryOp::Lt => {
                // Issue #3019: delegate ordering one mappingproxy layer at a
                // time so reflected comparisons mirror CPython (`p < q` calls
                // `p.mapping < q`, which falls back to `q.mapping > p.mapping`
                // and reports `'>'`, not `'<'`).
                if left.is_builtin_object()
                    && let Some(left_proxied) = pyrust_builtins::mapping_proxy::unwrap_one(&left)
                {
                    return self.eval_binary(left_proxied, BinaryOp::Lt, right);
                }
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__lt__", "__gt__", skip_forward)
                {
                    return r;
                }
                if right.is_builtin_object()
                    && let Some(right_proxied) = pyrust_builtins::mapping_proxy::unwrap_one(&right)
                {
                    return self.eval_binary(right_proxied, BinaryOp::Gt, left);
                }
                if let Some(r) = set_subset_cmp(self, &left, &right, BinaryOp::Lt) {
                    return r;
                }
                self.compare(left, right, BinaryOp::Lt, "<", |o| o.is_lt())
            }
            BinaryOp::Le => {
                if left.is_builtin_object()
                    && let Some(left_proxied) = pyrust_builtins::mapping_proxy::unwrap_one(&left)
                {
                    return self.eval_binary(left_proxied, BinaryOp::Le, right);
                }
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__le__", "__ge__", skip_forward)
                {
                    return r;
                }
                if right.is_builtin_object()
                    && let Some(right_proxied) = pyrust_builtins::mapping_proxy::unwrap_one(&right)
                {
                    return self.eval_binary(right_proxied, BinaryOp::Ge, left);
                }
                if let Some(r) = set_subset_cmp(self, &left, &right, BinaryOp::Le) {
                    return r;
                }
                self.compare(left, right, BinaryOp::Le, "<=", |o| o.is_le())
            }
            BinaryOp::Gt => {
                if left.is_builtin_object()
                    && let Some(left_proxied) = pyrust_builtins::mapping_proxy::unwrap_one(&left)
                {
                    return self.eval_binary(left_proxied, BinaryOp::Gt, right);
                }
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__gt__", "__lt__", skip_forward)
                {
                    return r;
                }
                if right.is_builtin_object()
                    && let Some(right_proxied) = pyrust_builtins::mapping_proxy::unwrap_one(&right)
                {
                    return self.eval_binary(right_proxied, BinaryOp::Lt, left);
                }
                if let Some(r) = set_subset_cmp(self, &left, &right, BinaryOp::Gt) {
                    return r;
                }
                self.compare(left, right, BinaryOp::Gt, ">", |o| o.is_gt())
            }
            BinaryOp::Ge => {
                if left.is_builtin_object()
                    && let Some(left_proxied) = pyrust_builtins::mapping_proxy::unwrap_one(&left)
                {
                    return self.eval_binary(left_proxied, BinaryOp::Ge, right);
                }
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__ge__", "__le__", skip_forward)
                {
                    return r;
                }
                if right.is_builtin_object()
                    && let Some(right_proxied) = pyrust_builtins::mapping_proxy::unwrap_one(&right)
                {
                    return self.eval_binary(right_proxied, BinaryOp::Le, left);
                }
                if let Some(r) = set_subset_cmp(self, &left, &right, BinaryOp::Ge) {
                    return r;
                }
                self.compare(left, right, BinaryOp::Ge, ">=", |o| o.is_ge())
            }
            BinaryOp::Pow => {
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__pow__", "__rpow__", skip_forward)
                {
                    return r;
                }
                // Issue #1204/#2544: extract scalar numeric subclass backing while
                // keeping originals for subclass-named TypeError diagnostics.
                let cl = unwrap_numeric_subclass(&left);
                let cr = unwrap_numeric_subclass(&right);
                // Canonical 5-type numeric `**` via pyrust_core::NumericOps (#458):
                // covers Int, Bool, Float, BigInt, and Complex in one site.
                if let Some(result) = dispatch_numeric_binop(BinaryOp::Pow, &cl, &cr) {
                    return result;
                }
                Err(unsupported_operand("** or pow()", &left, &right))
            }
            BinaryOp::BitAnd => {
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__and__", "__rand__", skip_forward)
                {
                    return r;
                }
                if let Some(r) = set_binary_op(self, &left, &right, SetOp::And, "&") {
                    return r;
                }
                let cl = unwrap_numeric_subclass(&left);
                let cr = unwrap_numeric_subclass(&right);
                // Canonical 5-type numeric `&` via pyrust_core::NumericOps (#458):
                // preserves `bool & bool -> bool`, handles Int/BigInt, and raises
                // TypeError for Float/Complex pairs.
                if let Some(result) =
                    dispatch_numeric_binop_with_originals(BinaryOp::BitAnd, &left, &right, &cl, &cr)
                {
                    return result;
                }
                Err(unsupported_operand("&", &left, &right))
            }
            BinaryOp::BitOr => {
                // Issue #2936 / #3019: CPython's `mappingproxy_or` merges the
                // *proxied mapping* (`PyNumber_Or(pp->mapping, other)`), so
                // dict-backed, class-backed, and object-backed proxies all
                // delegate to their proxied mapping (allowing `OrderedDict.__ror__`
                // and custom mapping `__or__`/`__ror__` to run).
                let left = pyrust_builtins::mapping_proxy::proxied_value(&left).unwrap_or(left);
                let right = pyrust_builtins::mapping_proxy::proxied_value(&right).unwrap_or(right);
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__or__", "__ror__", skip_forward)
                {
                    return r;
                }
                // PEP 584: dict | dict → new merged dict (right wins on key collision).
                // Covers plain `dict` and PyInstance dict subclasses; PyInstance subclasses
                // with a custom `__or__` were already handled by the dunder path above.
                if let Some(lhs_entries) = dict_entries_from_value(&left) {
                    // A mappingproxy's `|` is `dict.__or__`, so a failing merge
                    // reports a mappingproxy operand as `dict` (CPython 3.12).
                    let left_type = bitor_operand_type_name(&left);
                    let right_type = bitor_operand_type_name(&right);
                    let Some(rhs_entries) = dict_entries_from_value(&right) else {
                        return Err(pyrust_core::type_err!(
                            "unsupported operand type(s) for |: '{left_type}' and '{right_type}'"
                        ));
                    };
                    // #1914: dedup via user `__eq__` for `PyKey::Object` keys.
                    // `dict_extend_dedup` keeps the raw fast path for the common
                    // all-primitive case; later values win on duplicate keys.
                    let mut merged = if let Some(dict) = dict_clone_from_value(&left) {
                        dict
                    } else {
                        let mut dict = PyDict::default();
                        self.dict_extend_dedup(&mut dict, lhs_entries)?;
                        dict
                    };
                    self.dict_extend_dedup(&mut merged, rhs_entries)?;
                    return Ok(Value::dict(merged));
                }
                if let Some(r) = set_binary_op(self, &left, &right, SetOp::Or, "|") {
                    return r;
                }
                // `types.GenericAlias` operands: the aliases `typing` stores as
                // `GenericAlias` values (`List[int]`, `Optional[int]`,
                // `Literal[1]`) build `typing.Union[...]`; PEP 585 aliases
                // (`list[int] | None`) build a `types.UnionType`.
                let alias_operand = pyrust_builtins::generic_alias::is_generic_alias(&left)
                    || pyrust_builtins::generic_alias::is_generic_alias(&right);
                // Bare `typing.List` / `typing.Union` are classes in PyRust;
                // CPython builds (or rejects) `Union[...]` for them too.
                if (alias_operand
                    || matches!(left.kind(), ValueKind::PyClass(_))
                    || matches!(right.kind(), ValueKind::PyClass(_)))
                    && let Some(result) = crate::interpreter::typing_union_hook(self, &left, &right)
                {
                    return result;
                }
                if alias_operand {
                    let unionable = |value: &Value| {
                        is_union_operand(value)
                            || pyrust_builtins::generic_alias::is_generic_alias(value)
                    };
                    if unionable(&left) && unionable(&right) {
                        let lhs = coerce_none_to_nonetype(left);
                        let rhs = coerce_none_to_nonetype(right);
                        return Ok(pyrust_builtins::union_type::make_union_type(lhs, rhs));
                    }
                }
                // PEP 604: `type | type` (and `None | type`, `type | None`,
                // `UnionType | type`, etc.) creates a `types.UnionType`.
                // `None` is coerced to `NoneType` as the union component.
                // At least one operand must be a strict type (PyClass / BuiltinFunction /
                // UnionType): `None | None` has neither side as a type and must raise
                // TypeError, matching CPython 3.12 (`type.__or__` is what makes it work).
                if is_union_operand(&left)
                    && is_union_operand(&right)
                    && (is_strict_type_union_operand(&left) || is_strict_type_union_operand(&right))
                {
                    let lhs = coerce_none_to_nonetype(left);
                    let rhs = coerce_none_to_nonetype(right);
                    return Ok(pyrust_builtins::union_type::make_union_type(lhs, rhs));
                }
                // `None | None`: both operands looked like union components but neither
                // was a type, so CPython raises TypeError with the operand-type message.
                if is_union_operand(&left) && is_union_operand(&right) {
                    let lt = crate::interpreter::error_type_name_str(&left);
                    let rt = crate::interpreter::error_type_name_str(&right);
                    return Err(pyrust_core::type_err!(
                        "unsupported operand type(s) for |: '{lt}' and '{rt}'"
                    ));
                }
                let cl = unwrap_numeric_subclass(&left);
                let cr = unwrap_numeric_subclass(&right);
                // Canonical 5-type numeric `|` via pyrust_core::NumericOps (#458).
                if let Some(result) =
                    dispatch_numeric_binop_with_originals(BinaryOp::BitOr, &left, &right, &cl, &cr)
                {
                    return result;
                }
                // A mappingproxy's `|` / `__ror__` is `dict.__or__`, so a failing
                // merge names it `dict` on either side (CPython 3.12).
                let lt = bitor_operand_type_name(&left);
                let rt = bitor_operand_type_name(&right);
                Err(pyrust_core::type_err!(
                    "unsupported operand type(s) for |: '{lt}' and '{rt}'"
                ))
            }
            BinaryOp::BitXor => {
                if let Some(r) =
                    self.try_dunder_binary_from(&left, &right, "__xor__", "__rxor__", skip_forward)
                {
                    return r;
                }
                if let Some(r) = set_binary_op(self, &left, &right, SetOp::Xor, "^") {
                    return r;
                }
                let cl = unwrap_numeric_subclass(&left);
                let cr = unwrap_numeric_subclass(&right);
                // Canonical 5-type numeric `^` via pyrust_core::NumericOps (#458).
                if let Some(result) =
                    dispatch_numeric_binop_with_originals(BinaryOp::BitXor, &left, &right, &cl, &cr)
                {
                    return result;
                }
                Err(unsupported_operand("^", &left, &right))
            }
            BinaryOp::LShift => {
                if let Some(r) = self.try_dunder_binary_from(
                    &left,
                    &right,
                    "__lshift__",
                    "__rlshift__",
                    skip_forward,
                ) {
                    return r;
                }
                let cl = unwrap_numeric_subclass(&left);
                let cr = unwrap_numeric_subclass(&right);
                // Canonical 5-type numeric `<<` via pyrust_core::NumericOps (#458).
                if let Some(result) =
                    dispatch_numeric_binop_with_originals(BinaryOp::LShift, &left, &right, &cl, &cr)
                {
                    return result;
                }
                Err(unsupported_operand("<<", &left, &right))
            }
            BinaryOp::RShift => {
                if let Some(r) = self.try_dunder_binary_from(
                    &left,
                    &right,
                    "__rshift__",
                    "__rrshift__",
                    skip_forward,
                ) {
                    return r;
                }
                let cl = unwrap_numeric_subclass(&left);
                let cr = unwrap_numeric_subclass(&right);
                // Canonical 5-type numeric `>>` via pyrust_core::NumericOps (#458).
                if let Some(result) =
                    dispatch_numeric_binop_with_originals(BinaryOp::RShift, &left, &right, &cl, &cr)
                {
                    return result;
                }
                Err(unsupported_operand(">>", &left, &right))
            }
            BinaryOp::In => self.eval_in(right, left),
            BinaryOp::NotIn => Ok(Value::bool_(!self.eval_in(right, left)?.truthy_raw())),
            BinaryOp::Is => Ok(Value::bool_(values_are_identical(&left, &right))),
            BinaryOp::IsNot => Ok(Value::bool_(!values_are_identical(&left, &right))),
            BinaryOp::And | BinaryOp::Or => unreachable!("short-circuit handled earlier"),
        }
    }
}
