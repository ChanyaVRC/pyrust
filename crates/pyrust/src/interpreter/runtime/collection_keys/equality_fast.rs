/// Outcome of the borrow-only sequence equality fast path used by
/// `values_user_eq` for list/tuple pairs.
enum SeqFast {
    Resolved(bool),
    NeedsDispatch,
}

fn pair_may_need_dispatch(a: &Value, b: &Value) -> bool {
    matches!(
        a.kind(),
        ValueKind::PyInstance(_)
            | ValueKind::Generator(_)
            | ValueKind::List(_)
            | ValueKind::Tuple(_)
            | ValueKind::Dict(_)
            | ValueKind::Set(_)
            | ValueKind::BuiltinObject { .. }
    ) || matches!(
        b.kind(),
        ValueKind::PyInstance(_)
            | ValueKind::Generator(_)
            | ValueKind::List(_)
            | ValueKind::Tuple(_)
            | ValueKind::Dict(_)
            | ValueKind::Set(_)
            | ValueKind::BuiltinObject { .. }
    )
}

/// Resolve the common scalar pair without building either `ValueKind`.
/// Equal pairs only need the left tag check; an unequal pair verifies both
/// tags before deciding that Python dispatch is impossible.
fn scalar_pair_fast_eq(left: &Value, right: &Value) -> Option<bool> {
    if left.scalar_bits_equal(right) {
        return Some(true);
    }
    if left.cannot_user_eq() {
        if left == right {
            return Some(true);
        }
        if right.cannot_user_eq() {
            return Some(false);
        }
    }
    None
}

fn value_can_use_raw_eq(value: &Value) -> bool {
    if value.cannot_user_eq() {
        return !value.is_identical_nan(value);
    }
    let alias = value.clone();
    !pair_may_need_dispatch(value, &alias) && value == &alias
}

/// Compare equal-length sequence snapshots without invoking Python code.
fn try_seq_fast_eq(a: &[Value], b: &[Value]) -> SeqFast {
    debug_assert_eq!(a.len(), b.len());
    for (left, right) in a.iter().zip(b.iter()) {
        if let Some(equal) = scalar_pair_fast_eq(left, right) {
            if equal {
                continue;
            }
            return SeqFast::Resolved(false);
        }
        if pair_may_need_dispatch(left, right) {
            if values_are_identical(left, right) {
                continue;
            }
            return SeqFast::NeedsDispatch;
        }
        if left == right || left.is_identical_nan(right) {
            continue;
        }
        return SeqFast::Resolved(false);
    }
    SeqFast::Resolved(true)
}

/// Compare exact dictionaries in one pass while every reached key/value pair
/// is safe for core equality. `None` hands recursive, callback-capable, or
/// non-reflexive (NaN) values to the identity-aware guarded path.
fn try_dict_fast_eq(left: &PyDict, right: &PyDict) -> Option<bool> {
    if left.len() != right.len() {
        return Some(false);
    }
    if left.may_have_dynamic_key() || right.may_have_dynamic_key() {
        return None;
    }
    for (key, left_value) in left.iter() {
        let Some(right_value) = right.get(key) else {
            return Some(false);
        };
        if left_value.scalar_bits_equal(right_value) {
            continue;
        }
        if !value_can_use_raw_eq(left_value) {
            return None;
        }
        if left_value == right_value {
            continue;
        }
        if value_can_use_raw_eq(right_value) {
            return Some(false);
        }
        return None;
    }
    Some(true)
}

/// Extract a container subclass backing only when it inherits base equality.
fn coerce_container_backing_for_eq(value: &Value) -> Option<Value> {
    let backing = coerce_subclass_backing(value, &["__eq__"])?;
    let is_container = matches!(
        backing.kind(),
        ValueKind::List(_)
            | ValueKind::Tuple(_)
            | ValueKind::Dict(_)
            | ValueKind::Set(_)
            | ValueKind::Bytes(_)
    ) || pyrust_builtins::frozenset::as_items(&backing).is_some()
        || pyrust_builtins::bytearray::as_bytearray_snapshot(&backing).is_some();
    is_container.then_some(backing)
}

/// Builtin container type whose native `tp_richcompare` implements `==`/`!=`
/// for a value (plain or the backing of a subclass instance).
#[derive(Clone, Copy, PartialEq, Eq)]
enum EqContainerKind {
    List,
    Tuple,
    Dict,
    Set,
    Frozenset,
    Bytes,
    ByteArray,
}

impl EqContainerKind {
    fn of_backing(backing: &Value) -> Option<Self> {
        match backing.kind() {
            ValueKind::List(_) => Some(Self::List),
            ValueKind::Tuple(_) => Some(Self::Tuple),
            ValueKind::Dict(_) => Some(Self::Dict),
            ValueKind::Set(_) => Some(Self::Set),
            ValueKind::Bytes(_) => Some(Self::Bytes),
            _ if pyrust_builtins::frozenset::as_items(backing).is_some() => Some(Self::Frozenset),
            _ if pyrust_builtins::bytearray::as_bytearray_snapshot(backing).is_some() => {
                Some(Self::ByteArray)
            }
            _ => None,
        }
    }

    /// Whether the native slot of `self` handles an `other` operand instead
    /// of answering `NotImplemented`.  `set`/`frozenset` accept each other and
    /// `bytearray` accepts `bytes` (buffer comparison); `bytes` only accepts
    /// `bytes`, so `b"a" == bytearray(b"a")` succeeds through the reflected
    /// `bytearray` slot.
    fn accepts(self, other: Self) -> bool {
        self == other
            || matches!(
                (self, other),
                (Self::Set, Self::Frozenset)
                    | (Self::Frozenset, Self::Set)
                    | (Self::ByteArray, Self::Bytes)
            )
    }
}

/// Which operands' own `==`/`!=` methods a caller already ran (each returned
/// `NotImplemented`) before handing the pair to `container_richcompare`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeclinedSlots {
    None,
    Left,
    Both,
}

/// One operand of a `==`/`!=` comparison seen through its builtin container
/// type: a plain container, or an instance of a container subclass.
struct ContainerEqSide {
    backing: Value,
    kind: EqContainerKind,
    /// `Some(class)` for a subclass instance, `None` for a plain container.
    instance_class: Option<Rc<RefCell<PyClass>>>,
    /// True when the comparison slot is the inherited native one, i.e. the
    /// subclass does not define the `==`/`!=` method itself.
    native: bool,
}

/// View `value` as a container operand of the `slot` (`__eq__`/`__ne__`)
/// comparison, or `None` when it is not a builtin container (subclass).
fn container_eq_side(value: &Value, slot: &str) -> Option<ContainerEqSide> {
    if let Some(inst) = value.as_py_instance_rc() {
        let backing = crate::interpreter::effective_builtin_receiver(value, &[])?;
        let kind = EqContainerKind::of_backing(&backing)?;
        let class = Rc::clone(&inst.borrow().class);
        return Some(ContainerEqSide {
            native: crate::interpreter::effective_builtin_receiver(value, &[slot]).is_some(),
            backing,
            kind,
            instance_class: Some(class),
        });
    }
    let kind = EqContainerKind::of_backing(value)?;
    Some(ContainerEqSide {
        backing: value.clone(),
        kind,
        instance_class: None,
        native: true,
    })
}

impl ContainerEqSide {
    /// CPython's "right operand type is a proper subtype of the left" test
    /// that gives the reflected slot priority in `do_richcompare`.
    fn is_proper_subtype_of(&self, base: &ContainerEqSide) -> bool {
        let Some(class) = &self.instance_class else {
            return false;
        };
        match &base.instance_class {
            Some(base_class) => {
                !Rc::ptr_eq(class, base_class)
                    && crate::interpreter::class_is_subclass_of(class, base_class)
            }
            None => self.kind == base.kind,
        }
    }
}
