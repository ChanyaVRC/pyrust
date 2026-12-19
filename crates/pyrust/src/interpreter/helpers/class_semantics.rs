#[inline]
pub(crate) fn class_is_subclass_of(
    class: &Rc<RefCell<PyClass>>,
    expected: &Rc<RefCell<PyClass>>,
) -> bool {
    if Rc::ptr_eq(class, expected) {
        return true;
    }
    // The synthetic `object` class is a universal parent: every PyClass
    // (primitive or user-defined) reports it as the terminal of
    // `__mro__`.  `class_is_subclass_of(_, object)` must agree so
    // `issubclass(int, int.__bases__[0])` and `isinstance(x, object)`
    // hold — see Copilot review on #463.
    if expected.borrow().canonical_tag == Some(pyrust_core::CanonicalClassTag::Object) {
        return true;
    }
    class_inherits_from_borrowing(class, expected)
}

const ISINSTANCE_PLAIN_TARGET_KNOWN: u8 = 1 << 0;
const ISINSTANCE_PLAIN_TARGET: u8 = 1 << 1;
const ISINSTANCE_PLAIN_RECEIVER_KNOWN: u8 = 1 << 2;
const ISINSTANCE_PLAIN_RECEIVER: u8 = 1 << 3;
const ISSUBCLASS_PLAIN_TARGET_KNOWN: u8 = 1 << 4;
const ISSUBCLASS_PLAIN_TARGET: u8 = 1 << 5;
const CLASS_HAS_CALL_KNOWN: u8 = 1 << 6;
const CLASS_HAS_CALL: u8 = 1 << 7;
const ISINSTANCE_FAST_MAX_TUPLE_DEPTH: u8 = 8;

/// Merge one `(known, value)` bit pair into `PyClass::isinstance_plan_cache`,
/// preserving any sibling bits that were recorded under the same
/// `(mutation_version, class_epoch)` stamp.
#[inline]
fn merge_isinstance_plan_bits(class: &Rc<RefCell<PyClass>>, known_mask: u8, value_bits: u8) {
    let borrowed = class.borrow();
    let version = borrowed.mutation_version.get();
    let Some((stamp_version, stamp_epoch)) = pyrust_core::class_cache_stamp(version) else {
        return;
    };
    let existing = match borrowed.isinstance_plan_cache.get() {
        Some((v, e, bits)) if v == stamp_version && e == stamp_epoch => bits,
        _ => 0,
    };
    let field_mask = known_mask | (known_mask << 1);
    let updated = (existing & !field_mask) | known_mask | value_bits;
    borrowed
        .isinstance_plan_cache
        .set(Some((stamp_version, stamp_epoch, updated)));
}

/// Record whether `class` is a plain `isinstance(..., class)` target under its
/// current `(mutation_version, class_epoch)` stamp (issue #3820).
///
/// The slow path (`isinstance_check`) passes `true` only after verifying that
/// `class` has no metaclass `__instancecheck__`, no class-level
/// `__instancecheck__` hook, is not a structural `typing.Protocol`, has no
/// `legacy_alias_delegate`, and is not the `type` singleton.  Any subsequent
/// class, base, or metaclass mutation bumps the class epoch and invalidates the
/// stamp.
#[inline]
pub(crate) fn record_isinstance_plain_target(class: &Rc<RefCell<PyClass>>, is_plain_target: bool) {
    let value_bits = if is_plain_target {
        ISINSTANCE_PLAIN_TARGET
    } else {
        0
    };
    merge_isinstance_plan_bits(class, ISINSTANCE_PLAIN_TARGET_KNOWN, value_bits);
}

/// Record whether `class` is a plain `issubclass(..., class)` target under its
/// current `(mutation_version, class_epoch)` stamp (issue #3916).
///
/// The slow path (`issubclass_check`) passes `true` only after verifying that
/// `class` has no metaclass `__subclasscheck__`, no class-level
/// `__subclasscheck__` hook, is not a structural `typing.Protocol`, and has no
/// `legacy_alias_delegate`.  Any subsequent class, base, or metaclass mutation
/// bumps the class epoch and invalidates the stamp.
#[inline]
pub(crate) fn record_issubclass_plain_target(class: &Rc<RefCell<PyClass>>, is_plain_target: bool) {
    let value_bits = if is_plain_target {
        ISSUBCLASS_PLAIN_TARGET
    } else {
        0
    };
    merge_isinstance_plan_bits(class, ISSUBCLASS_PLAIN_TARGET_KNOWN, value_bits);
}

/// Whether instances of `class` cannot forge `__class__` on an `isinstance`
/// miss — i.e., `class`'s MRO defines neither a custom `__getattribute__`
/// (excluding `object`'s default slot wrapper) nor a `__class__` attribute.
///
/// Cached directly on `PyClass::isinstance_plan_cache` under the class's
/// `(mutation_version, class_epoch)` stamp (issue #3820), shared between the
/// zero-dispatch fast path and the slow-path miss tail.
#[inline]
pub(crate) fn class_is_plain_isinstance_receiver(class: &Rc<RefCell<PyClass>>) -> bool {
    {
        let borrowed = class.borrow();
        let version = borrowed.mutation_version.get();
        if let Some((cached_version, cached_epoch, bits)) = borrowed.isinstance_plan_cache.get()
            && (bits & ISINSTANCE_PLAIN_RECEIVER_KNOWN) != 0
            && pyrust_core::class_cache_stamp_matches(version, cached_version, cached_epoch)
        {
            return (bits & ISINSTANCE_PLAIN_RECEIVER) != 0;
        }
    }
    class_is_plain_isinstance_receiver_slow(class)
}

#[cold]
#[inline(never)]
fn class_is_plain_isinstance_receiver_slow(class: &Rc<RefCell<PyClass>>) -> bool {
    let has_override =
        class_has_custom_getattribute(class) || lookup_class_attr(class, "__class__").is_some();
    let is_plain = !has_override;
    let value_bits = if is_plain {
        ISINSTANCE_PLAIN_RECEIVER
    } else {
        0
    };
    merge_isinstance_plan_bits(class, ISINSTANCE_PLAIN_RECEIVER_KNOWN, value_bits);
    is_plain
}

/// Whether `class`'s MRO defines `"__call__"` — i.e., whether instances of
/// `class` satisfy Python's `callable(inst)` predicate (issue #4249).
///
/// Cached directly in bits 6–7 of `PyClass::isinstance_plan_cache` under the
/// class's `(mutation_version, class_epoch)` stamp, preserving sibling bits
/// `0..=5` and refusing to cache when `mutation_version == u64::MAX` or the
/// global class epoch is saturated.
#[inline]
pub(crate) fn class_has_call_attr(class: &Rc<RefCell<PyClass>>) -> bool {
    {
        let borrowed = class.borrow();
        let version = borrowed.mutation_version.get();
        if let Some((cached_version, cached_epoch, bits)) = borrowed.isinstance_plan_cache.get()
            && (bits & CLASS_HAS_CALL_KNOWN) != 0
            && pyrust_core::class_cache_stamp_matches(version, cached_version, cached_epoch)
        {
            return (bits & CLASS_HAS_CALL) != 0;
        }
    }
    class_has_call_attr_slow(class)
}

/// Zero-`Rc::clone` helper for `callable(inst)` on a borrowed `PyInstance`
/// (issue #4249). Checks bits 6–7 of `inst.class`'s `isinstance_plan_cache`
/// without cloning the class `Rc` or walking the MRO `IndexMap` on cache hits.
#[inline]
pub(crate) fn instance_class_has_call_attr(inst: &Rc<RefCell<PyInstance>>) -> bool {
    let inst_borrowed = inst.borrow();
    class_has_call_attr(&inst_borrowed.class)
}

#[cold]
#[inline(never)]
fn class_has_call_attr_slow(class: &Rc<RefCell<PyClass>>) -> bool {
    let has_call = lookup_class_attr(class, "__call__").is_some();
    let value_bits = if has_call { CLASS_HAS_CALL } else { 0 };
    merge_isinstance_plan_bits(class, CLASS_HAS_CALL_KNOWN, value_bits);
    has_call
}

#[inline]
fn isinstance_plan_has_plain_target(class: &PyClass) -> bool {
    let Some((cached_version, cached_epoch, bits)) = class.isinstance_plan_cache.get() else {
        return false;
    };
    (bits & (ISINSTANCE_PLAIN_TARGET_KNOWN | ISINSTANCE_PLAIN_TARGET))
        == (ISINSTANCE_PLAIN_TARGET_KNOWN | ISINSTANCE_PLAIN_TARGET)
        && pyrust_core::class_cache_stamp_matches(
            class.mutation_version.get(),
            cached_version,
            cached_epoch,
        )
}

#[inline]
fn issubclass_plan_has_plain_target(class: &PyClass) -> bool {
    let Some((cached_version, cached_epoch, bits)) = class.isinstance_plan_cache.get() else {
        return false;
    };
    (bits & (ISSUBCLASS_PLAIN_TARGET_KNOWN | ISSUBCLASS_PLAIN_TARGET))
        == (ISSUBCLASS_PLAIN_TARGET_KNOWN | ISSUBCLASS_PLAIN_TARGET)
        && pyrust_core::class_cache_stamp_matches(
            class.mutation_version.get(),
            cached_version,
            cached_epoch,
        )
}

/// Zero-dispatch `issubclass(cls, classinfo)` fast path (issue #3916).
///
/// Only handles single `PyClass`-vs-`PyClass` checks. Unlike `isinstance`,
/// CPython 3.12's `PyObject_IsSubclass` dispatches `type(classinfo).__subclasscheck__`
/// even when `cls is classinfo`, so `Rc::ptr_eq` is checked only after proving
/// that `classinfo` is hook-free (canonical `object`/primitive or stamped plain
/// target under its current `(mutation_version, class_epoch)` stamp).
///
/// Returns `None` for non-class `cls`, tuple/union/instance/invalid `classinfo`,
/// uncached targets, or hook-bearing/Protocol/legacy-alias targets so the caller
/// falls through to canonical `issubclass_check`.
#[inline]
pub(crate) fn issubclass_fast(cls: &Value, classinfo: &Value) -> Option<bool> {
    let Some(pyrust_core::Opaque::PyClass(cls_rc)) = cls.as_opaque() else {
        return None;
    };
    let Some(pyrust_core::Opaque::PyClass(classinfo_rc)) = classinfo.as_opaque() else {
        return None;
    };
    let is_plain = {
        let classinfo_borrowed = classinfo_rc.borrow();
        match classinfo_borrowed.canonical_tag {
            Some(pyrust_core::CanonicalClassTag::Object) => return Some(true),
            Some(tag) => tag.is_primitive(),
            None => issubclass_plan_has_plain_target(&classinfo_borrowed),
        }
    };
    if !is_plain {
        return None;
    }
    if Rc::ptr_eq(cls_rc, classinfo_rc) {
        return Some(true);
    }
    Some(class_inherits_from_borrowing(cls_rc, classinfo_rc))
}

/// Non-cloning MRO base-chain search (excludes the universal `object` root,
/// which callers check via `CanonicalClassTag::Object` without TLS access).
///
/// Fast-paths 0-hop (`base.is_none()`), 1-hop direct-base, and 2-hop
/// single-inheritance checks inline without recursive calls, delegating deeper
/// chains and multiple inheritance to [`class_inherits_from_borrowing_slow`].
#[inline]
fn class_inherits_from_borrowing(
    class: &Rc<RefCell<PyClass>>,
    expected: &Rc<RefCell<PyClass>>,
) -> bool {
    let borrowed = class.borrow();
    if let Some(ref base) = borrowed.base {
        if Rc::ptr_eq(base, expected) {
            return true;
        }
        if borrowed.extra_bases.is_empty() {
            let base_borrowed = base.borrow();
            if let Some(ref grand) = base_borrowed.base {
                if Rc::ptr_eq(grand, expected) {
                    return true;
                }
                if base_borrowed.extra_bases.is_empty() {
                    return class_inherits_from_borrowing_slow(grand, expected);
                }
            } else if base_borrowed.extra_bases.is_empty() {
                return false;
            }
            drop(base_borrowed);
            return class_inherits_from_borrowing_slow(base, expected);
        }
    } else if borrowed.extra_bases.is_empty() {
        return false;
    }
    drop(borrowed);
    class_inherits_from_borrowing_slow(class, expected)
}

#[inline(never)]
fn class_inherits_from_borrowing_slow(
    class: &Rc<RefCell<PyClass>>,
    expected: &Rc<RefCell<PyClass>>,
) -> bool {
    let borrowed = class.borrow();
    if let Some(ref base) = borrowed.base
        && (Rc::ptr_eq(base, expected) || class_inherits_from_borrowing_slow(base, expected))
    {
        return true;
    }
    for extra in &borrowed.extra_bases {
        if Rc::ptr_eq(extra, expected) || class_inherits_from_borrowing_slow(extra, expected) {
            return true;
        }
    }
    false
}

/// True for value kinds whose exact Python type is an immutable canonical
/// primitive class (`int`, `bool`, `float`, `str`, `bytes`, `list`, `tuple`,
/// `dict`, `set`, `complex`, `NoneType`, `NotImplementedType`, `ellipsis`),
/// whose MRO contains only canonical primitive classes and `object`.
#[inline]
fn is_exact_primitive_kind(obj_kind: &ValueKind<'_>) -> bool {
    matches!(
        obj_kind,
        ValueKind::Int(_)
            | ValueKind::BigInt(_)
            | ValueKind::Bool(_)
            | ValueKind::Float(_)
            | ValueKind::Str(_)
            | ValueKind::Bytes(_)
            | ValueKind::List(_)
            | ValueKind::Tuple(_)
            | ValueKind::Dict(_)
            | ValueKind::Set(_)
            | ValueKind::Complex(_, _)
            | ValueKind::None
            | ValueKind::NotImplemented
            | ValueKind::Ellipsis
    )
}

#[inline]
fn primitive_tag_matches_kind(obj_kind: &ValueKind<'_>, tag: PrimitiveClassKind) -> bool {
    match tag {
        pyrust_core::CanonicalClassTag::Int => matches!(
            obj_kind,
            ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
        ),
        pyrust_core::CanonicalClassTag::Bool => matches!(obj_kind, ValueKind::Bool(_)),
        pyrust_core::CanonicalClassTag::Str => matches!(obj_kind, ValueKind::Str(_)),
        pyrust_core::CanonicalClassTag::Float => matches!(obj_kind, ValueKind::Float(_)),
        pyrust_core::CanonicalClassTag::List => matches!(obj_kind, ValueKind::List(_)),
        pyrust_core::CanonicalClassTag::Tuple => matches!(obj_kind, ValueKind::Tuple(_)),
        pyrust_core::CanonicalClassTag::Dict => match obj_kind {
            ValueKind::Dict(_) => true,
            ValueKind::BuiltinObject { ops, .. } => {
                ops.canonical_class_tag() == Some(pyrust_core::CanonicalClassTag::Dict)
            }
            _ => false,
        },
        pyrust_core::CanonicalClassTag::Set => matches!(obj_kind, ValueKind::Set(_)),
        pyrust_core::CanonicalClassTag::Bytes => matches!(obj_kind, ValueKind::Bytes(_)),
        pyrust_core::CanonicalClassTag::Bytearray => matches!(
            obj_kind,
            ValueKind::BuiltinObject { ops, .. }
                if ops.canonical_class_tag()
                    == Some(pyrust_core::CanonicalClassTag::Bytearray)
        ),
        pyrust_core::CanonicalClassTag::Complex => matches!(obj_kind, ValueKind::Complex(_, _)),
        pyrust_core::CanonicalClassTag::Frozenset => matches!(
            obj_kind,
            ValueKind::BuiltinObject { ops, .. }
                if ops.canonical_class_tag()
                    == Some(pyrust_core::CanonicalClassTag::Frozenset)
        ),
        pyrust_core::CanonicalClassTag::MappingProxy => matches!(
            obj_kind,
            ValueKind::BuiltinObject { ops, .. }
                if ops.canonical_class_tag()
                    == Some(pyrust_core::CanonicalClassTag::MappingProxy)
        ),
        pyrust_core::CanonicalClassTag::NoneType => matches!(obj_kind, ValueKind::None),
        pyrust_core::CanonicalClassTag::NotImplementedType => {
            matches!(obj_kind, ValueKind::NotImplemented)
        }
        pyrust_core::CanonicalClassTag::Ellipsis => matches!(obj_kind, ValueKind::Ellipsis),
        pyrust_core::CanonicalClassTag::Object
        | pyrust_core::CanonicalClassTag::GenericAlias
        | pyrust_core::CanonicalClassTag::TypeAliasType
        | pyrust_core::CanonicalClassTag::TypeVar
        | pyrust_core::CanonicalClassTag::ParamSpec
        | pyrust_core::CanonicalClassTag::ParamSpecArgs
        | pyrust_core::CanonicalClassTag::ParamSpecKwargs
        | pyrust_core::CanonicalClassTag::TypeVarTuple => false,
    }
}

/// Zero-dispatch `isinstance(obj, cls)` fast path following CPython 3.12's
/// `object_recursive_isinstance` order (issue #3820).
///
/// Uses inline NaN-box tag accessors (`as_opaque`, `as_inline_int`,
/// `as_py_instance_rc`, `as_tuple`) so primitive-int, user-instance, and
/// small-tuple hot paths never materialize a full `ValueKind`.
///
/// Returns `Some(verdict)` only when the answer is provably identical to the
/// canonical `isinstance_check` path without running Python code; returns
/// `None` for any uncached target class, hook-bearing metaclass/class,
/// `Protocol`, `typing.Union`, `types.UnionType`, custom `__class__` receiver,
/// or invalid `classinfo` so the caller falls back to the generic builtin path.
#[inline]
pub(crate) fn isinstance_fast(obj: &Value, cls: &Value) -> Option<bool> {
    if let Some(opaque) = cls.as_opaque() {
        return match opaque {
            pyrust_core::Opaque::PyClass(cls_rc) => isinstance_fast_class(obj, cls_rc),
            pyrust_core::Opaque::SmallTuple1 { items, .. } => {
                isinstance_fast_tuple(obj, items, ISINSTANCE_FAST_MAX_TUPLE_DEPTH)
            }
            pyrust_core::Opaque::SmallTuple2 { items, .. } => {
                isinstance_fast_tuple(obj, items, ISINSTANCE_FAST_MAX_TUPLE_DEPTH)
            }
            pyrust_core::Opaque::SmallTuple3 { items, .. } => {
                isinstance_fast_tuple(obj, items, ISINSTANCE_FAST_MAX_TUPLE_DEPTH)
            }
            _ => None,
        };
    }
    if let Some(items) = cls.as_tuple() {
        return isinstance_fast_tuple(obj, items, ISINSTANCE_FAST_MAX_TUPLE_DEPTH);
    }
    None
}

#[inline]
pub(crate) fn isinstance_fast_class(obj: &Value, cls_rc: &Rc<RefCell<PyClass>>) -> Option<bool> {
    if obj.as_inline_int().is_some() {
        return isinstance_fast_inline_int_class(cls_rc);
    }
    if let Some(inst) = obj.as_py_instance_rc() {
        return isinstance_fast_instance_class(inst, cls_rc);
    }
    isinstance_fast_other_class(obj, &obj.kind(), cls_rc)
}

/// Zero-allocation two-class `isinstance(obj, (t0, t1))` fast path (#4163).
///
/// Mirrors `isinstance_fast_tuple` for a 2-element class tuple without
/// materializing a `SmallTuple2` or cloning either `Rc<RefCell<PyClass>>`.
/// Short-circuits to `Some(true)` on a `t0` match and returns `None` on any
/// uncached/hook-bearing class or custom `__class__` receiver so the caller
/// falls back to canonical `isinstance`.
#[inline]
pub(crate) fn isinstance_fast_pair(
    obj: &Value,
    t0: &Rc<RefCell<PyClass>>,
    t1: &Rc<RefCell<PyClass>>,
) -> Option<bool> {
    if obj.as_inline_int().is_some() {
        return match isinstance_fast_inline_int_class(t0)? {
            true => Some(true),
            false => isinstance_fast_inline_int_class(t1),
        };
    }
    if let Some(inst) = obj.as_py_instance_rc() {
        return match isinstance_fast_instance_class(inst, t0)? {
            true => Some(true),
            false => isinstance_fast_instance_class(inst, t1),
        };
    }
    let obj_kind = obj.kind();
    match isinstance_fast_other_class(obj, &obj_kind, t0)? {
        true => Some(true),
        false => isinstance_fast_other_class(obj, &obj_kind, t1),
    }
}

#[inline]
fn isinstance_fast_inline_int_class(cls_rc: &Rc<RefCell<PyClass>>) -> Option<bool> {
    let cls_borrowed = cls_rc.borrow();
    if let Some(tag) = cls_borrowed.canonical_tag {
        if tag.is_primitive() || tag == pyrust_core::CanonicalClassTag::Object {
            return Some(matches!(
                tag,
                pyrust_core::CanonicalClassTag::Int | pyrust_core::CanonicalClassTag::Object
            ));
        }
        return None;
    }
    if cls_borrowed.builtin_type_tag.is_some() {
        return Some(false);
    }
    isinstance_plan_has_plain_target(&cls_borrowed).then_some(false)
}

#[inline]
fn isinstance_fast_instance_class(
    inst: &Rc<RefCell<PyInstance>>,
    cls_rc: &Rc<RefCell<PyClass>>,
) -> Option<bool> {
    let inst_borrowed = inst.borrow();
    let inst_class = &inst_borrowed.class;
    // CPython 3.12 `Py_IS_TYPE(inst, cls)` wins before any
    // `__instancecheck__` hook.
    if Rc::ptr_eq(inst_class, cls_rc) {
        return Some(true);
    }
    let target_plain = {
        let cls_borrowed = cls_rc.borrow();
        if cls_borrowed.canonical_tag == Some(pyrust_core::CanonicalClassTag::Object) {
            return Some(true);
        }
        isinstance_plan_has_plain_target(&cls_borrowed)
    };
    if !target_plain {
        return None;
    }
    if class_inherits_from_borrowing(inst_class, cls_rc) {
        return Some(true);
    }
    class_is_plain_isinstance_receiver(inst_class).then_some(false)
}

fn isinstance_fast_tuple(obj: &Value, items: &[Value], depth: u8) -> Option<bool> {
    if obj.as_inline_int().is_some() {
        return isinstance_fast_tuple_inline_int(items, depth);
    }
    if let Some(inst) = obj.as_py_instance_rc() {
        return isinstance_fast_tuple_instance(inst, items, depth);
    }
    let obj_kind = obj.kind();
    isinstance_fast_tuple_other(obj, &obj_kind, items, depth)
}

fn isinstance_fast_tuple_inline_int(items: &[Value], depth: u8) -> Option<bool> {
    if depth == 0 {
        return None;
    }
    for item in items {
        let verdict = if let Some(opaque) = item.as_opaque() {
            match opaque {
                pyrust_core::Opaque::PyClass(cls_rc) => isinstance_fast_inline_int_class(cls_rc),
                pyrust_core::Opaque::SmallTuple1 { items, .. } => {
                    isinstance_fast_tuple_inline_int(items, depth - 1)
                }
                pyrust_core::Opaque::SmallTuple2 { items, .. } => {
                    isinstance_fast_tuple_inline_int(items, depth - 1)
                }
                pyrust_core::Opaque::SmallTuple3 { items, .. } => {
                    isinstance_fast_tuple_inline_int(items, depth - 1)
                }
                _ => None,
            }
        } else if let Some(nested) = item.as_tuple() {
            isinstance_fast_tuple_inline_int(nested, depth - 1)
        } else {
            None
        };
        match verdict {
            Some(true) => return Some(true),
            Some(false) => {}
            None => return None,
        }
    }
    Some(false)
}

fn isinstance_fast_tuple_instance(
    inst: &Rc<RefCell<PyInstance>>,
    items: &[Value],
    depth: u8,
) -> Option<bool> {
    if depth == 0 {
        return None;
    }
    for item in items {
        let verdict = if let Some(opaque) = item.as_opaque() {
            match opaque {
                pyrust_core::Opaque::PyClass(cls_rc) => {
                    isinstance_fast_instance_class(inst, cls_rc)
                }
                pyrust_core::Opaque::SmallTuple1 { items, .. } => {
                    isinstance_fast_tuple_instance(inst, items, depth - 1)
                }
                pyrust_core::Opaque::SmallTuple2 { items, .. } => {
                    isinstance_fast_tuple_instance(inst, items, depth - 1)
                }
                pyrust_core::Opaque::SmallTuple3 { items, .. } => {
                    isinstance_fast_tuple_instance(inst, items, depth - 1)
                }
                _ => None,
            }
        } else if let Some(nested) = item.as_tuple() {
            isinstance_fast_tuple_instance(inst, nested, depth - 1)
        } else {
            None
        };
        match verdict {
            Some(true) => return Some(true),
            Some(false) => {}
            None => return None,
        }
    }
    Some(false)
}

fn isinstance_fast_tuple_other(
    obj: &Value,
    obj_kind: &ValueKind<'_>,
    items: &[Value],
    depth: u8,
) -> Option<bool> {
    if depth == 0 {
        return None;
    }
    for item in items {
        let verdict = if let Some(opaque) = item.as_opaque() {
            match opaque {
                pyrust_core::Opaque::PyClass(cls_rc) => {
                    isinstance_fast_other_class(obj, obj_kind, cls_rc)
                }
                pyrust_core::Opaque::SmallTuple1 { items, .. } => {
                    isinstance_fast_tuple_other(obj, obj_kind, items, depth - 1)
                }
                pyrust_core::Opaque::SmallTuple2 { items, .. } => {
                    isinstance_fast_tuple_other(obj, obj_kind, items, depth - 1)
                }
                pyrust_core::Opaque::SmallTuple3 { items, .. } => {
                    isinstance_fast_tuple_other(obj, obj_kind, items, depth - 1)
                }
                _ => None,
            }
        } else if let Some(nested) = item.as_tuple() {
            isinstance_fast_tuple_other(obj, obj_kind, nested, depth - 1)
        } else {
            None
        };
        match verdict {
            Some(true) => return Some(true),
            Some(false) => {}
            None => return None,
        }
    }
    Some(false)
}

fn isinstance_fast_other_class(
    obj: &Value,
    obj_kind: &ValueKind<'_>,
    cls_rc: &Rc<RefCell<PyClass>>,
) -> Option<bool> {
    if matches!(obj_kind, ValueKind::PyClass(_)) {
        return (cls_rc.borrow().canonical_tag == Some(pyrust_core::CanonicalClassTag::Object))
            .then_some(true);
    }
    let cls_borrowed = cls_rc.borrow();
    if let Some(tag) = cls_borrowed.canonical_tag {
        if tag == pyrust_core::CanonicalClassTag::Object {
            return Some(true);
        }
        if tag.is_primitive() {
            return Some(primitive_tag_matches_kind(obj_kind, tag));
        }
        return None;
    }
    if cls_borrowed.builtin_type_tag.is_some() {
        drop(cls_borrowed);
        return canonical_class_isinstance_fast(obj, cls_rc);
    }
    if is_exact_primitive_kind(obj_kind) && isinstance_plan_has_plain_target(&cls_borrowed) {
        return Some(false);
    }
    None
}

/// Compare an exception class against a canonical built-in exception class.
///
/// Walks the immutable canonical exception tags. Python-visible names are not
/// identities and may legitimately be reused by unrelated user classes.
#[inline]
pub(crate) fn class_is_builtin_exception_subclass(
    class: &Rc<RefCell<PyClass>>,
    built_in_name: &str,
) -> bool {
    pyrust_core::class_chain_contains_builtin_exception(class, built_in_name)
}

/// Runtime-side "is this class an exception?" predicate used by the
/// `raise`/`except` machinery.  Answers with the same rule as the canonical
/// `pyrust_core::class_chain_contains_exception` — the base chain reaches the
/// `BaseException` tag — so the runtime and `Value::repr`/`Value::str` paths
/// cannot drift apart (issue #429: divergence here let `raise
/// GeneratorExit(...)` succeed while `repr(GeneratorExit(...))` fell back
/// to the default `<X object>` formatting).  The answer is read from the
/// class's stamped classification, so raising, matching and constructing do
/// not each re-walk the chain (issue #3426).
pub(crate) fn is_exception_class(class: &Rc<RefCell<PyClass>>) -> bool {
    classify_exception_class(class).exception
}

/// The effective `__iter__` for a `PyInstance`: a USER-defined `__iter__`
/// wins; an inherited builtin slot sentinel (`BuiltinFunction("dict.__iter__")`
/// etc., exposed since #2387) on a BACKED instance returns `None`, so callers
/// iterate the backing primitive directly and attach the container-specific
/// mutation guard.  ONE decision shared by the `for`-loop `GetIter` arm and
/// the `iter()` builtin (issue #2400 — the previous mirrored copies were the
/// #2324 duplicate-decision drift pattern).
pub(crate) fn effective_user_iter(
    class: &Rc<RefCell<PyClass>>,
    inst_rc: &Rc<RefCell<PyInstance>>,
) -> Option<Value> {
    lookup_class_attr(class, "__iter__").filter(|method| {
        instance_builtin_data(inst_rc).is_none()
            || !is_inherited_builtin_iter_sentinel(class, method)
    })
}

/// Issue #2335: does any class in `class`'s MRO carry the sticky
/// `new_slot_wrapped` flag — i.e. has `__new__` ever been assigned to or
/// deleted from this class (or an ancestor) at runtime?  CPython installs the
/// generic `slot_tp_new` wrapper on the first such mutation and never reverts
/// it; the wrapped state is inherited by subclasses.  When set, `object.__new__`
/// rejects excess constructor args ("takes exactly one argument") even though
/// the attribute now resolves back to `object.__new__` through the MRO.
pub(crate) fn class_chain_new_slot_wrapped(class: &Rc<RefCell<PyClass>>) -> bool {
    let borrowed = class.borrow();
    if borrowed.new_slot_wrapped.get() {
        return true;
    }
    if let Some(base) = &borrowed.base
        && class_chain_new_slot_wrapped(base)
    {
        return true;
    }
    borrowed
        .extra_bases
        .iter()
        .any(class_chain_new_slot_wrapped)
}

/// Issue #2299: does `class`'s `__hash__` resolve to the implicit
/// `__hash__ = None` that the unhashable built-in types (`list`/`dict`/`set`/
/// `bytearray`) carry on their *type*?  Returns `true` only when an unhashable
/// builtin is reached in the MRO *before* any class supplies its own
/// `__hash__` in its own dict.
///
/// This distinguishes `class L(list): pass` (inherits the builtin's `None` →
/// unhashable) from `class R(list): __hash__ = object.__hash__` (re-enables
/// hashing, so the builtin's `None` is shadowed and `R` is hashable again),
/// matching CPython.  A linear single-inheritance walk suffices for these
/// builtin subclasses; the `extra_bases` branch keeps the same first-defining
/// -class-wins order via the C3 MRO.
pub(crate) fn class_hash_inherits_builtin_none(class: &Rc<RefCell<PyClass>>) -> bool {
    #[inline]
    fn is_unhashable_primitive(class: &Rc<RefCell<PyClass>>) -> bool {
        matches!(
            primitive_class_kind(class),
            Some(
                PrimitiveClassKind::List
                    | PrimitiveClassKind::Dict
                    | PrimitiveClassKind::Set
                    | PrimitiveClassKind::Bytearray
            )
        )
    }

    let borrowed = class.borrow();
    // A class that defines `__hash__` in its own dict shadows anything further
    // down the MRO — so it is *not* unhashable-by-inheritance, regardless of
    // what value it set (`None`, `object.__hash__`, or a function).
    if borrowed.attrs.contains_key("__hash__") {
        return false;
    }
    // An unhashable builtin carries its `__hash__ = None` implicitly (injected
    // by `env.rs::get_attr_class`, not stored in `attrs`).  Reaching one before
    // any explicit `__hash__` means the resolution lands on that `None`.
    if is_unhashable_primitive(class) {
        return true;
    }
    if !borrowed.extra_bases.is_empty() {
        drop(borrowed);
        for cls in c3_linearize_classes(class) {
            let b = cls.borrow();
            if b.attrs.contains_key("__hash__") {
                return false;
            }
            drop(b);
            if is_unhashable_primitive(&cls) {
                return true;
            }
        }
        return false;
    }
    match &borrowed.base {
        Some(base) => class_hash_inherits_builtin_none(base),
        None => false,
    }
}

/// Set of special-exception classifications a class may inherit, all derived
/// in a single non-cloning MRO walk (issue #1967).  Previously
/// `instantiate_exception` ran ~12 separate cloning base-chain scans per
/// constructed exception; this collects every match in one pass.
///
/// Classifications use the immutable canonical exception tag, never the
/// Python-visible class name. User subclasses inherit a classification when
/// the walk reaches their tagged built-in base; unrelated same-named classes
/// do not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExcClassKinds {
    /// `true` if the chain reaches `BaseException`: the class is an exception
    /// class at all.
    pub(crate) exception: bool,
    pub(crate) stop_iteration: bool,
    pub(crate) syntax_error: bool,
    pub(crate) os_error: bool,
    pub(crate) system_exit: bool,
    pub(crate) unicode_decode_error: bool,
    pub(crate) unicode_encode_error: bool,
    pub(crate) unicode_translate_error: bool,
    pub(crate) name_error: bool,
    pub(crate) import_error: bool,
    pub(crate) attribute_error: bool,
    pub(crate) base_exception_group: bool,
    /// `true` if any class in the MRO defines a user (Python) `__new__`.
    /// Plain built-in exceptions and their attribute-only subclasses leave this
    /// `false`, letting `construct_exception_instance` skip the `__new__` MRO
    /// lookup entirely on the hot `raise ValueError("x")` path.  A built-in
    /// `__new__` can never shadow a user `__new__` (built-in `__new__` only
    /// lives on base classes, which are less derived), so a node-wise "any user
    /// `__new__`" test matches the prior MRO-first `.filter(UserFunction)` check.
    pub(crate) has_user_new: bool,
    /// `true` if any class in the MRO defines a user (Python) `__init__`.
    /// Same rationale as [`has_user_new`](Self::has_user_new): `BaseException`
    /// supplies a built-in `__init__`, so plain built-in exceptions stay `false`.
    pub(crate) has_user_init: bool,
}

impl ExcClassKinds {
    fn merge_builtin_exception_name(&mut self, name: Option<&'static str>) {
        let Some(name) = name else {
            return;
        };
        match name {
            "BaseException" => self.exception = true,
            "StopIteration" => self.stop_iteration = true,
            "SyntaxError" => self.syntax_error = true,
            "OSError" => self.os_error = true,
            "SystemExit" => self.system_exit = true,
            "UnicodeDecodeError" => self.unicode_decode_error = true,
            "UnicodeEncodeError" => self.unicode_encode_error = true,
            "UnicodeTranslateError" => self.unicode_translate_error = true,
            "NameError" => self.name_error = true,
            "ImportError" => self.import_error = true,
            "AttributeError" => self.attribute_error = true,
            "BaseExceptionGroup" => self.base_exception_group = true,
            _ => {}
        }
    }

    /// The flags in bit order: flag `i` is bit `i` of [`Self::to_bits`], and
    /// [`Self::from_bits`] reads each one back by the same index.
    fn flags(&self) -> [bool; 14] {
        [
            self.exception,
            self.stop_iteration,
            self.syntax_error,
            self.os_error,
            self.system_exit,
            self.unicode_decode_error,
            self.unicode_encode_error,
            self.unicode_translate_error,
            self.name_error,
            self.import_error,
            self.attribute_error,
            self.base_exception_group,
            self.has_user_new,
            self.has_user_init,
        ]
    }

    /// Pack the classification for `PyClass::exception_kinds_cache`.
    fn to_bits(self) -> u16 {
        self.flags()
            .iter()
            .enumerate()
            .fold(0, |bits, (index, &flag)| bits | (u16::from(flag) << index))
    }

    /// Inverse of [`Self::to_bits`].
    fn from_bits(bits: u16) -> Self {
        let flag = |index: usize| bits & (1 << index) != 0;
        ExcClassKinds {
            exception: flag(0),
            stop_iteration: flag(1),
            syntax_error: flag(2),
            os_error: flag(3),
            system_exit: flag(4),
            unicode_decode_error: flag(5),
            unicode_encode_error: flag(6),
            unicode_translate_error: flag(7),
            name_error: flag(8),
            import_error: flag(9),
            attribute_error: flag(10),
            base_exception_group: flag(11),
            has_user_new: flag(12),
            has_user_init: flag(13),
        }
    }

    /// `true` when construction needs nothing beyond `BaseException`'s own
    /// state (`args` and `__traceback__`): the class belongs to no built-in
    /// family that initialises extra attributes or validates its arguments.
    /// `__new__` / `__init__` overrides are reported separately.
    pub(crate) fn has_base_layout_only(&self) -> bool {
        !(self.stop_iteration
            || self.syntax_error
            || self.os_error
            || self.system_exit
            || self.unicode_decode_error
            || self.unicode_encode_error
            || self.unicode_translate_error
            || self.name_error
            || self.import_error
            || self.attribute_error
            || self.base_exception_group)
    }
}

/// Classify `class` against every special built-in exception name
/// (issue #1967), reusing the class's stamped classification when it is still
/// current (issue #3426).
///
/// The classification is a function of the immutable exception tags and the
/// `__new__` / `__init__` attributes along the base chain.  Every class
/// attribute write bumps the mutated class's `mutation_version` and the
/// global class epoch, so a matching `(version, epoch)` stamp proves no class
/// in the chain changed since the walk that produced the cached bits — the
/// same contract as the per-class construction cache.
pub(crate) fn classify_exception_class(class: &Rc<RefCell<PyClass>>) -> ExcClassKinds {
    let stamp = {
        let borrowed = class.borrow();
        let version = borrowed.mutation_version.get();
        if let Some((cached_version, cached_epoch, bits)) = borrowed.exception_kinds_cache.get()
            && pyrust_core::class_cache_stamp_matches(version, cached_version, cached_epoch)
        {
            return ExcClassKinds::from_bits(bits);
        }
        pyrust_core::class_cache_stamp(version)
    };
    // The walk runs no Python code, so the stamp read above is still the one
    // the classification was derived under.
    let kinds = classify_exception_class_uncached(class);
    if let Some((version, epoch)) = stamp {
        class
            .borrow()
            .exception_kinds_cache
            .set(Some((version, epoch, kinds.to_bits())));
    }
    kinds
}

/// Classify `class` in a single borrowing walk of its base chain
/// (issue #1967).
fn classify_exception_class_uncached(class: &Rc<RefCell<PyClass>>) -> ExcClassKinds {
    let mut kinds = ExcClassKinds::default();
    fn walk(class: &Rc<RefCell<PyClass>>, kinds: &mut ExcClassKinds) {
        let borrowed = class.borrow();
        kinds.merge_builtin_exception_name(borrowed.builtin_exception_name);
        // Detect user-defined or native-stdlib-defined __new__/__init__ in the
        // same walk so plain built-in exceptions (`builtin_exception_name.is_some()`)
        // keep skipping the dedicated MRO lookups.
        if borrowed.builtin_exception_name.is_none() {
            if !kinds.has_user_new
                && matches!(
                    borrowed.attrs.get("__new__").map(Value::kind),
                    Some(ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_))
                )
            {
                kinds.has_user_new = true;
            }
            if !kinds.has_user_init
                && matches!(
                    borrowed.attrs.get("__init__").map(Value::kind),
                    Some(ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_))
                )
            {
                kinds.has_user_init = true;
            }
        }
        if let Some(base) = &borrowed.base {
            walk(base, kinds);
        }
        for b in &borrowed.extra_bases {
            walk(b, kinds);
        }
    }
    walk(class, &mut kinds);
    kinds
}

/// Return `true` if any class in the MRO of `class` (including `class`
/// itself, excluding the implicit `object` root) has `slots: None`.
///
/// CPython rule: `__slots__` only prevents instance `__dict__` creation when
/// *every* class in the MRO (between the leaf class and `object`) declares
/// `__slots__`.  If any ancestor has no `__slots__`, it contributes a
/// `__dict__` and slot enforcement is bypassed.  This covers both:
/// - `class Child(SlottedParent): pass` — Child has `slots: None`
/// - `class GrandChild(Child): __slots__ = ('x',)` — Child has `slots: None`
pub(crate) fn mro_has_unslotted_ancestor(class: &Rc<RefCell<PyClass>>) -> bool {
    // Built-in primitive and canonical types (`dict`, `list`, `set`, `int`,
    // `str`, …) have `tp_dictoffset == 0` in CPython and do not contribute an
    // instance `__dict__` to slotted subclasses (exceptions have
    // `canonical_tag == None` and `slots == None`, so they still count as
    // unslotted ancestors).
    if is_primitive_class(class) {
        return false;
    }
    let (canonical_tag, slots, base, extra_bases) = {
        let borrowed = class.borrow();
        (
            borrowed.canonical_tag,
            borrowed.slots.clone(),
            borrowed.base.clone(),
            borrowed.extra_bases.clone(),
        )
    };
    if canonical_tag.is_some() {
        return false;
    }
    if slots.is_none() {
        return true;
    }
    if let Some(ref b) = base
        && !Rc::ptr_eq(b, &object_class_singleton())
        && mro_has_unslotted_ancestor(b)
    {
        return true;
    }
    extra_bases
        .iter()
        .filter(|b| !Rc::ptr_eq(b, &object_class_singleton()))
        .any(mro_has_unslotted_ancestor)
}

/// Return `true` if `name` is listed in the `__slots__` of `class` or any of
/// its ancestors (excluding the implicit `object` root).
///
/// CPython allocates a slot descriptor for every name in `__slots__` along the
/// MRO, so the set of allowed slot names on an instance is the *union* of all
/// `__slots__` across the chain — not just the leaf class's.  This mirrors the
/// traversal of `mro_has_unslotted_ancestor`.
pub(crate) fn mro_slot_allows(class: &Rc<RefCell<PyClass>>, name: &str) -> bool {
    let (slots, base, extra_bases) = {
        let borrowed = class.borrow();
        (
            borrowed.slots.clone(),
            borrowed.base.clone(),
            borrowed.extra_bases.clone(),
        )
    };
    if let Some(ref slot_set) = slots
        && slot_set.contains(name)
    {
        return true;
    }
    if let Some(ref b) = base
        && !Rc::ptr_eq(b, &object_class_singleton())
        && mro_slot_allows(b, name)
    {
        return true;
    }
    extra_bases
        .iter()
        .filter(|b| !Rc::ptr_eq(b, &object_class_singleton()))
        .any(|b| mro_slot_allows(b, name))
}

/// Return `true` if instances of `class` must NOT expose a `__dict__`
/// (issue #2076).  CPython suppresses the instance `__dict__` when the class
/// declares `__slots__`, none of the slots is `'__dict__'`, and no ancestor in
/// the MRO is unslotted (an unslotted ancestor reintroduces `tp_dictoffset`).
/// Mirrors the condition guarding `__slots__` setattr enforcement.
pub(crate) fn class_suppresses_instance_dict(class: &Rc<RefCell<PyClass>>) -> bool {
    class.borrow().slots.is_some()
        && !mro_slot_allows(class, "__dict__")
        && !mro_has_unslotted_ancestor(class)
}

/// Handle `instance.__dict__ = value` (issues #1942 / #1981).
///
/// CPython's `tp_setattro` routes assignment to the `__dict__` slot through a
/// dedicated setter that *replaces* the instance dict wholesale (rather than
/// storing an attribute literally named `__dict__`).  The value must be a
/// `dict`; anything else raises `TypeError`.
///
/// The assigned dict is stored **by reference** as the instance's live backing
/// store (#1981): `obj.__dict__ is d` holds, later mutations of `d` are visible
/// as attribute reads (and vice-versa), and non-str keys round-trip (they're
/// just never attribute-accessible).
///
/// `other.__dict__` evaluates to an `instance_dict` proxy in pyrust (CPython
/// returns the backing dict itself).  A proxy isn't a first-class dict Value,
/// so we materialise a fresh dict from its visible entries and back the
/// instance with that — live aliasing against the *source* instance is not
/// reproduced for the proxy case (out of scope for #1981's criteria).
pub(crate) fn replace_instance_dict(
    instance: &Rc<RefCell<PyInstance>>,
    value: &Value,
) -> Result<()> {
    // Real dict: store it verbatim so identity + aliasing are preserved.
    if value.is_dict() {
        let mut inst = instance.borrow_mut();
        if !inst.attrs.is_dict_exposed() {
            inst.attrs.clear_inline();
        }
        inst.attrs.set_dict_ref(value.clone());
        return Ok(());
    }
    // instance_dict proxy: no first-class dict to alias; snapshot its visible
    // entries into a fresh dict and back the instance with that.
    match pyrust_builtins::instance_dict::as_instance_dict_items(value) {
        Some(items) => {
            let mut map = pyrust_core::PyDict::default();
            for (k, v) in items {
                map.insert(k, v);
            }
            let mut inst = instance.borrow_mut();
            if !inst.attrs.is_dict_exposed() {
                inst.attrs.clear_inline();
            }
            inst.attrs.set_dict_ref(Value::dict(map));
            Ok(())
        }
        None => {
            let type_name = pyrust_core::builtin_type_name(value);
            Err(pyrust_core::type_err!(
                "__dict__ must be set to a dictionary, not a '{type_name}'"
            ))
        }
    }
}

#[cfg(test)]
mod isinstance_fast_tests {
    use super::*;

    fn make_class(name: &str, base: Option<Rc<RefCell<PyClass>>>) -> Rc<RefCell<PyClass>> {
        Rc::new(RefCell::new(PyClass::new(
            name,
            name,
            base,
            IndexMap::new(),
        )))
    }

    fn make_instance(class: &Rc<RefCell<PyClass>>) -> Value {
        Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class: Rc::clone(class),
            attrs: InstanceAttrs::default(),
        })))
    }

    #[test]
    fn exact_instance_matches_even_when_target_unstamped_or_non_plain() {
        let cls = make_class("Hooked", None);
        let inst = make_instance(&cls);
        let cls_val = Value::py_class(Rc::clone(&cls));

        // Unstamped target still answers exact-type match immediately.
        assert_eq!(isinstance_fast(&inst, &cls_val), Some(true));

        // Even when explicitly marked non-plain (e.g. metaclass __instancecheck__
        // returning False), CPython 3.12 Py_IS_TYPE precedes __instancecheck__.
        record_isinstance_plain_target(&cls, false);
        assert_eq!(isinstance_fast(&inst, &cls_val), Some(true));

        // A subclass instance must fall back (`None`) when target is non-plain.
        let sub = make_class("SubHooked", Some(Rc::clone(&cls)));
        let sub_inst = make_instance(&sub);
        assert_eq!(isinstance_fast(&sub_inst, &cls_val), None);
    }

    #[test]
    fn stamped_plain_target_mro_and_hierarchy_invalidation() {
        let base_a = make_class("BaseA", None);
        let base_b = make_class("BaseB", None);
        let child = make_class("Child", Some(Rc::clone(&base_a)));
        let inst = make_instance(&child);

        let a_val = Value::py_class(Rc::clone(&base_a));
        let b_val = Value::py_class(Rc::clone(&base_b));

        // Unstamped targets fall back to slow path.
        assert_eq!(isinstance_fast(&inst, &a_val), None);
        assert_eq!(isinstance_fast(&inst, &b_val), None);

        // Stamp both as plain targets.
        record_isinstance_plain_target(&base_a, true);
        record_isinstance_plain_target(&base_b, true);
        assert_eq!(isinstance_fast(&inst, &a_val), Some(true));
        assert_eq!(isinstance_fast(&inst, &b_val), Some(false));
        assert!(child.borrow().isinstance_plan_cache.get().is_some());

        // Simulate `__bases__` reassignment (`Child.__bases__ = (BaseB,)`):
        // mutating `base` + bumping mutation_version and class epoch must
        // invalidate cached stamps and immediately reflect the new hierarchy.
        {
            let mut c = child.borrow_mut();
            c.base = Some(Rc::clone(&base_b));
            c.bump_mutation_version();
        }
        pyrust_core::bump_class_epoch();

        // After epoch bump, stale target stamps fall back (`None`).
        assert_eq!(isinstance_fast(&inst, &a_val), None);
        assert_eq!(isinstance_fast(&inst, &b_val), None);

        // Re-stamping observes the updated base chain.
        record_isinstance_plain_target(&base_a, true);
        record_isinstance_plain_target(&base_b, true);
        assert_eq!(isinstance_fast(&inst, &a_val), Some(false));
        assert_eq!(isinstance_fast(&inst, &b_val), Some(true));
    }

    #[test]
    fn multiple_inheritance_extra_bases_and_sibling_bits_preserved() {
        let m1 = make_class("Mixin1", None);
        let m2 = make_class("Mixin2", None);
        let cls = make_class("Combined", Some(Rc::clone(&m1)));
        cls.borrow_mut().extra_bases.push(Rc::clone(&m2));

        let inst = make_instance(&cls);
        let m2_val = Value::py_class(Rc::clone(&m2));
        record_isinstance_plain_target(&m2, true);
        assert_eq!(isinstance_fast(&inst, &m2_val), Some(true));

        // Recording both receiver and target bits on the same class preserves both.
        assert!(class_is_plain_isinstance_receiver(&cls));
        record_isinstance_plain_target(&cls, true);
        let (_, _, bits) = cls.borrow().isinstance_plan_cache.get().unwrap();
        assert_eq!(
            bits,
            ISINSTANCE_PLAIN_TARGET_KNOWN
                | ISINSTANCE_PLAIN_TARGET
                | ISINSTANCE_PLAIN_RECEIVER_KNOWN
                | ISINSTANCE_PLAIN_RECEIVER
        );
        assert!(class_is_plain_isinstance_receiver(&cls));
        assert!(isinstance_plan_has_plain_target(&cls.borrow()));
    }

    #[test]
    fn custom_class_attr_receiver_falls_back_on_miss_and_invalidates_on_epoch() {
        let base = make_class("PlainBase", None);
        let other = make_class("OtherTarget", None);
        let sub = make_class("DynamicSub", Some(Rc::clone(&base)));
        let inst = make_instance(&sub);
        let other_val = Value::py_class(Rc::clone(&other));

        record_isinstance_plain_target(&other, true);
        assert_eq!(isinstance_fast(&inst, &other_val), Some(false));

        // Adding `__class__` to ancestor + bumping epoch invalidates receiver bit.
        base.borrow_mut()
            .attrs
            .insert("__class__".to_string(), Value::none());
        base.borrow().bump_mutation_version();
        pyrust_core::bump_class_epoch();

        record_isinstance_plain_target(&other, true);
        assert!(!class_is_plain_isinstance_receiver(&sub));
        assert_eq!(isinstance_fast(&inst, &other_val), None);
    }

    #[test]
    fn saturated_mutation_version_refuses_to_cache() {
        let cls = make_class("Saturated", None);
        cls.borrow().mutation_version.set(u64::MAX);
        record_isinstance_plain_target(&cls, true);
        assert_eq!(cls.borrow().isinstance_plan_cache.get(), None);
        assert!(!isinstance_plan_has_plain_target(&cls.borrow()));
    }

    #[test]
    fn tuple_fast_path_preserves_order_and_depth_limit() {
        let a = make_class("TupleA", None);
        let b = make_class("TupleB", None);
        let inst = make_instance(&b);

        // `a` is unstamped -> `(a, b)` must return `None` rather than skipping `a`.
        let pair_ab = Value::tuple(vec![
            Value::py_class(Rc::clone(&a)),
            Value::py_class(Rc::clone(&b)),
        ]);
        assert_eq!(isinstance_fast(&inst, &pair_ab), None);

        // Once `a` is stamped plain, `(a, b)` settles `Some(true)`.
        record_isinstance_plain_target(&a, true);
        assert_eq!(isinstance_fast(&inst, &pair_ab), Some(true));

        // Short-circuit before invalid leaf `(b, 123)` returns `Some(true)`.
        let pair_b_bad = Value::tuple(vec![Value::py_class(Rc::clone(&b)), Value::int(123)]);
        assert_eq!(isinstance_fast(&inst, &pair_b_bad), Some(true));

        // Miss before invalid leaf `(a, 123)` returns `None` so TypeError fires.
        let pair_a_bad = Value::tuple(vec![Value::py_class(Rc::clone(&a)), Value::int(123)]);
        assert_eq!(isinstance_fast(&inst, &pair_a_bad), None);

        // Nesting beyond `ISINSTANCE_FAST_MAX_TUPLE_DEPTH` falls back to slow path.
        let mut nested = Value::py_class(Rc::clone(&b));
        for _ in 0..=ISINSTANCE_FAST_MAX_TUPLE_DEPTH {
            nested = Value::tuple(vec![nested]);
        }
        assert_eq!(isinstance_fast(&inst, &nested), None);
    }

    #[test]
    fn issubclass_fast_plan_bits_do_not_disturb_isinstance_bits() {
        let cls = make_class("SharedStamp", None);
        assert!(class_is_plain_isinstance_receiver(&cls));
        record_isinstance_plain_target(&cls, true);
        record_issubclass_plain_target(&cls, true);

        let (_, _, bits) = cls.borrow().isinstance_plan_cache.get().unwrap();
        assert_eq!(
            bits,
            ISINSTANCE_PLAIN_TARGET_KNOWN
                | ISINSTANCE_PLAIN_TARGET
                | ISINSTANCE_PLAIN_RECEIVER_KNOWN
                | ISINSTANCE_PLAIN_RECEIVER
                | ISSUBCLASS_PLAIN_TARGET_KNOWN
                | ISSUBCLASS_PLAIN_TARGET
        );
        assert!(class_is_plain_isinstance_receiver(&cls));
        assert!(isinstance_plan_has_plain_target(&cls.borrow()));
        assert!(issubclass_plan_has_plain_target(&cls.borrow()));

        // Flipping issubclass target to false must preserve bits 0..=3.
        record_issubclass_plain_target(&cls, false);
        let (_, _, bits) = cls.borrow().isinstance_plan_cache.get().unwrap();
        assert_eq!(
            bits,
            ISINSTANCE_PLAIN_TARGET_KNOWN
                | ISINSTANCE_PLAIN_TARGET
                | ISINSTANCE_PLAIN_RECEIVER_KNOWN
                | ISINSTANCE_PLAIN_RECEIVER
                | ISSUBCLASS_PLAIN_TARGET_KNOWN
        );
        assert!(class_is_plain_isinstance_receiver(&cls));
        assert!(isinstance_plan_has_plain_target(&cls.borrow()));
        assert!(!issubclass_plan_has_plain_target(&cls.borrow()));

        // Flipping isinstance target to false must preserve bits 4..=5.
        record_issubclass_plain_target(&cls, true);
        record_isinstance_plain_target(&cls, false);
        let (_, _, bits) = cls.borrow().isinstance_plan_cache.get().unwrap();
        assert_eq!(
            bits,
            ISINSTANCE_PLAIN_TARGET_KNOWN
                | ISINSTANCE_PLAIN_RECEIVER_KNOWN
                | ISINSTANCE_PLAIN_RECEIVER
                | ISSUBCLASS_PLAIN_TARGET_KNOWN
                | ISSUBCLASS_PLAIN_TARGET
        );
        assert!(class_is_plain_isinstance_receiver(&cls));
        assert!(!isinstance_plan_has_plain_target(&cls.borrow()));
        assert!(issubclass_plan_has_plain_target(&cls.borrow()));
    }

    #[test]
    fn issubclass_fast_respects_stamp_mro_object_primitives_and_invalidation() {
        let base_a = make_class("SubBaseA", None);
        let base_b = make_class("SubBaseB", None);
        let mixin = make_class("SubMixin", None);
        let child = make_class("SubChild", Some(Rc::clone(&base_a)));
        child.borrow_mut().extra_bases.push(Rc::clone(&mixin));

        let a_val = Value::py_class(Rc::clone(&base_a));
        let b_val = Value::py_class(Rc::clone(&base_b));
        let mixin_val = Value::py_class(Rc::clone(&mixin));
        let child_val = Value::py_class(Rc::clone(&child));

        // Unstamped target falls back even for self-checks (`issubclass(A, A)`),
        // because CPython dispatches metaclass `__subclasscheck__` before identity.
        assert_eq!(issubclass_fast(&a_val, &a_val), None);
        assert_eq!(issubclass_fast(&child_val, &a_val), None);
        assert_eq!(issubclass_fast(&child_val, &mixin_val), None);

        // Non-plain stamp also falls back even for self-checks.
        record_issubclass_plain_target(&base_a, false);
        assert_eq!(issubclass_fast(&a_val, &a_val), None);
        assert_eq!(issubclass_fast(&child_val, &a_val), None);

        // Stamped plain targets settle directly.
        record_issubclass_plain_target(&base_a, true);
        record_issubclass_plain_target(&base_b, true);
        record_issubclass_plain_target(&mixin, true);
        assert_eq!(issubclass_fast(&a_val, &a_val), Some(true));
        assert_eq!(issubclass_fast(&child_val, &a_val), Some(true));
        assert_eq!(issubclass_fast(&child_val, &mixin_val), Some(true));
        assert_eq!(issubclass_fast(&child_val, &b_val), Some(false));

        // Non-class operands always fall back so hooks / TypeError order holds.
        assert_eq!(issubclass_fast(&Value::int(5), &a_val), None);
        assert_eq!(issubclass_fast(&child_val, &Value::int(5)), None);

        // Canonical `object` and primitive targets answer without needing a stamp.
        let obj_val = Value::py_class(object_class_singleton());
        assert_eq!(issubclass_fast(&child_val, &obj_val), Some(true));
        assert_eq!(issubclass_fast(&Value::int(5), &obj_val), None);
        let int_cls = primitive_class_by_name("int").unwrap();
        let bool_cls = primitive_class_by_name("bool").unwrap();
        let int_val = Value::py_class(int_cls);
        let bool_val = Value::py_class(bool_cls);
        assert_eq!(issubclass_fast(&bool_val, &int_val), Some(true));
        assert_eq!(issubclass_fast(&int_val, &bool_val), Some(false));
        assert_eq!(issubclass_fast(&int_val, &int_val), Some(true));

        // Live `__bases__` walk sees reassignment; epoch bump invalidates stamps.
        {
            let mut c = child.borrow_mut();
            c.base = Some(Rc::clone(&base_b));
            c.bump_mutation_version();
        }
        pyrust_core::bump_class_epoch();
        assert_eq!(issubclass_fast(&child_val, &a_val), None);
        assert_eq!(issubclass_fast(&child_val, &b_val), None);

        record_issubclass_plain_target(&base_a, true);
        record_issubclass_plain_target(&base_b, true);
        assert_eq!(issubclass_fast(&child_val, &a_val), Some(false));
        assert_eq!(issubclass_fast(&child_val, &b_val), Some(true));

        // Multi-hop single inheritance and intermediate extra_bases.
        let root = make_class("SubRoot", None);
        let mid_mixin = make_class("SubMidMixin", None);
        let mid = make_class("SubMid", Some(Rc::clone(&root)));
        mid.borrow_mut().extra_bases.push(Rc::clone(&mid_mixin));
        let leaf = make_class("SubLeaf", Some(Rc::clone(&mid)));
        let deep = make_class("SubDeep", Some(Rc::clone(&leaf)));
        let unrelated = make_class("SubUnrelated", None);
        for c in [&root, &mid_mixin, &mid, &leaf, &deep, &unrelated] {
            record_issubclass_plain_target(c, true);
        }
        let root_val = Value::py_class(Rc::clone(&root));
        let mid_mixin_val = Value::py_class(Rc::clone(&mid_mixin));
        let mid_val = Value::py_class(Rc::clone(&mid));
        let leaf_val = Value::py_class(Rc::clone(&leaf));
        let deep_val = Value::py_class(Rc::clone(&deep));
        let unrelated_val = Value::py_class(Rc::clone(&unrelated));

        assert_eq!(issubclass_fast(&leaf_val, &mid_val), Some(true));
        assert_eq!(issubclass_fast(&leaf_val, &root_val), Some(true));
        assert_eq!(issubclass_fast(&leaf_val, &mid_mixin_val), Some(true));
        assert_eq!(issubclass_fast(&deep_val, &root_val), Some(true));
        assert_eq!(issubclass_fast(&deep_val, &mid_mixin_val), Some(true));
        assert_eq!(issubclass_fast(&deep_val, &unrelated_val), Some(false));
        assert_eq!(issubclass_fast(&root_val, &unrelated_val), Some(false));

        // Saturated mutation_version refuses to cache.
        let sat = make_class("SubSaturated", None);
        sat.borrow().mutation_version.set(u64::MAX);
        record_issubclass_plain_target(&sat, true);
        assert_eq!(sat.borrow().isinstance_plan_cache.get(), None);
        assert!(!issubclass_plan_has_plain_target(&sat.borrow()));
    }

    #[test]
    fn class_has_call_attr_caches_invalidates_and_preserves_sibling_bits() {
        let base = make_class("CallBase", None);
        let child = make_class("CallChild", Some(Rc::clone(&base)));
        let inst_rc = Rc::new(RefCell::new(PyInstance {
            class: Rc::clone(&child),
            attrs: InstanceAttrs::default(),
        }));

        // Stamp bits 0..=5 first so we verify bits 6..=7 merge without clobbering.
        assert!(class_is_plain_isinstance_receiver(&child));
        record_isinstance_plain_target(&child, true);
        record_issubclass_plain_target(&child, true);

        assert!(!class_has_call_attr(&child));
        assert!(!instance_class_has_call_attr(&inst_rc));
        let (_, _, bits) = child.borrow().isinstance_plan_cache.get().unwrap();
        assert_eq!(
            bits,
            ISINSTANCE_PLAIN_TARGET_KNOWN
                | ISINSTANCE_PLAIN_TARGET
                | ISINSTANCE_PLAIN_RECEIVER_KNOWN
                | ISINSTANCE_PLAIN_RECEIVER
                | ISSUBCLASS_PLAIN_TARGET_KNOWN
                | ISSUBCLASS_PLAIN_TARGET
                | CLASS_HAS_CALL_KNOWN
        );
        assert!(class_is_plain_isinstance_receiver(&child));
        assert!(isinstance_plan_has_plain_target(&child.borrow()));
        assert!(issubclass_plan_has_plain_target(&child.borrow()));

        // Instance-level `__call__` MUST NOT affect `instance_class_has_call_attr`.
        inst_rc.borrow_mut().attrs.insert("__call__", Value::none());
        assert!(!instance_class_has_call_attr(&inst_rc));

        // Adding `__call__` on ancestor + bumping epoch invalidates `child`'s cache.
        base.borrow_mut()
            .attrs
            .insert("__call__".to_string(), Value::none());
        base.borrow().bump_mutation_version();
        pyrust_core::bump_class_epoch();

        assert!(class_has_call_attr(&child));
        assert!(instance_class_has_call_attr(&inst_rc));
        let (_, _, bits) = child.borrow().isinstance_plan_cache.get().unwrap();
        assert_eq!(bits, CLASS_HAS_CALL_KNOWN | CLASS_HAS_CALL);

        // Recording sibling bits after `CLASS_HAS_CALL` preserves bits 6..=7.
        record_isinstance_plain_target(&child, true);
        record_issubclass_plain_target(&child, false);
        assert!(class_is_plain_isinstance_receiver(&child));
        let (_, _, bits) = child.borrow().isinstance_plan_cache.get().unwrap();
        assert_eq!(
            bits,
            ISINSTANCE_PLAIN_TARGET_KNOWN
                | ISINSTANCE_PLAIN_TARGET
                | ISINSTANCE_PLAIN_RECEIVER_KNOWN
                | ISINSTANCE_PLAIN_RECEIVER
                | ISSUBCLASS_PLAIN_TARGET_KNOWN
                | CLASS_HAS_CALL_KNOWN
                | CLASS_HAS_CALL
        );
        assert!(class_has_call_attr(&child));

        // Deleting `__call__` on ancestor + bumping epoch reverts to false.
        base.borrow_mut().attrs.shift_remove("__call__");
        base.borrow().bump_mutation_version();
        pyrust_core::bump_class_epoch();
        assert!(!class_has_call_attr(&child));
        assert!(!instance_class_has_call_attr(&inst_rc));

        // Reassigning `child.base` to a callable base + bumping version & epoch
        // immediately reflects the new MRO.
        let call_base = make_class("CallBase2", None);
        call_base
            .borrow_mut()
            .attrs
            .insert("__call__".to_string(), Value::none());
        {
            let mut c = child.borrow_mut();
            c.base = Some(Rc::clone(&call_base));
            c.bump_mutation_version();
        }
        pyrust_core::bump_class_epoch();
        assert!(class_has_call_attr(&child));
        assert!(instance_class_has_call_attr(&inst_rc));

        // Saturated `mutation_version == u64::MAX` must never populate cache.
        let sat = make_class("CallSaturated", None);
        sat.borrow().mutation_version.set(u64::MAX);
        assert!(!class_has_call_attr(&sat));
        assert_eq!(sat.borrow().isinstance_plan_cache.get(), None);
        sat.borrow_mut()
            .attrs
            .insert("__call__".to_string(), Value::none());
        assert!(class_has_call_attr(&sat));
        assert_eq!(sat.borrow().isinstance_plan_cache.get(), None);
    }
}
