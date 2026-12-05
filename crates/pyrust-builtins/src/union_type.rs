//! `UnionType` — the result of `X | Y` on type objects.
//!
//! PEP 604 (Python 3.10+) lets you write `int | str` as a union type usable
//! in `isinstance()`, `issubclass()`, and annotations.  `type.__or__` returns
//! a `types.UnionType` carrying a flat tuple of component types.
//!
//! This module provides the pyrust equivalent as a `BuiltinTypeOps`
//! implementation backed by `UnionTypeState { args }`.

use std::any::Any;

use pyrust_core::{
    BuiltinState, BuiltinTypeOps, CanonicalClassTag, PyKey, Value, ValueKind, builtin_ops_is,
};

pub struct UnionTypeState {
    /// The component types, as a flat tuple.  Matches CPython's `__args__`.
    pub args: Value,
}

pub struct UnionTypeOps;

pub const UNION_TYPE_OPS: &UnionTypeOps = &UnionTypeOps;
pub const TYPE_NAME: &str = "types.UnionType";

/// `types.UnionType.__doc__` (CPython 3.12).
pub const DOC: &str = "Represent a PEP 604 union type

E.g. for int | str";

/// CPython 3.12.3 `types.UnionType` class-level member and getset descriptors.
pub const NATIVE_FIELDS: &[crate::native_field_descriptor::NativeFieldSpec] = &[
    crate::native_field_descriptor::NativeFieldSpec::member(
        crate::native_field_descriptor::NativeFieldDomain::UnionType,
        "__args__",
        None,
    ),
    crate::native_field_descriptor::NativeFieldSpec::getset(
        crate::native_field_descriptor::NativeFieldDomain::UnionType,
        "__parameters__",
        Some("Type variables in the types.UnionType."),
    ),
];

impl BuiltinTypeOps for UnionTypeOps {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, state: &BuiltinState) -> String {
        let borrow = state.borrow();
        let s = borrow
            .downcast_ref::<UnionTypeState>()
            .expect("UnionTypeOps: bad state");

        if let ValueKind::Tuple(items) = s.args.kind() {
            items
                .iter()
                .map(repr_type_component)
                .collect::<Vec<_>>()
                .join(" | ")
        } else {
            repr_type_component(&s.args)
        }
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<UnionTypeState>()?;
        match name {
            "__args__" => Some(s.args.clone()),
            // `_Py_make_parameters(__args__)`: the de-duplicated type
            // variables of the members (`(list[T] | int).__parameters__`).
            "__parameters__" => Some(crate::generic_alias::collect_parameters(&s.args)),
            // Class attributes of `types.UnionType` seen through an instance.
            "__module__" => Some(Value::string("types")),
            "__doc__" => Some(Value::string(DOC)),
            _ => None,
        }
    }

    /// Two unions are equal iff they contain the same set of types,
    /// regardless of order (`int | str == str | int`).  `==` against a
    /// `typing.Union[...]` alias is decided by the alias's reflected
    /// `_UnionGenericAlias.__eq__`, which compares the same member sets, so
    /// the operator result is symmetric.
    fn eq(&self, state: &BuiltinState, other: &Value) -> bool {
        let args = {
            let borrow = state.borrow();
            match borrow.downcast_ref::<UnionTypeState>() {
                Some(s) => s.args.clone(),
                None => return false,
            }
        };
        match union_type_args(other).or_else(|| crate::generic_alias::as_typing_union_args(other)) {
            Some(other_args) => crate::generic_alias::union_args_set_eq(&args, &other_args),
            None => false,
        }
    }

    /// `hash(int | str)` is `hash(frozenset(__args__))` in CPython; share the
    /// order-independent member hash with `typing.Union[...]` so equal unions
    /// of either spelling hash equal.
    fn hash(&self, state: &BuiltinState) -> Option<u64> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<UnionTypeState>()?;
        crate::generic_alias::union_args_set_hash(&s.args)
    }

    fn to_key(&self, state: &BuiltinState) -> Option<PyKey> {
        let combined = self.hash(state)?;
        let value = Value::builtin_object_shared(UNION_TYPE_OPS, state.clone());
        Some(PyKey::Object {
            hash: combined,
            value,
        })
    }
}

/// Repr for a single component of a union type.
/// For a class this is the qualified name.
/// `NoneType` displays as `None` in union repr (CPython: `int | None`, not `int | NoneType`).
/// For a nested UnionType we recursively repr it.
pub fn repr_type_component(v: &Value) -> String {
    match v.kind() {
        ValueKind::PyClass(rc) => {
            let class = rc.borrow();
            // `NoneType` displays as `None` in union repr (CPython: `int | None`).
            if class.canonical_tag == Some(CanonicalClassTag::NoneType) {
                "None".to_string()
            } else {
                // CPython's `union_repr_item`: `module.qualname` unless the
                // class lives in `builtins`.
                match class.attrs.get("__module__").and_then(|m| m.as_str()) {
                    Some(module) if module != "builtins" => {
                        format!("{module}.{}", class.qualname)
                    }
                    _ => class.qualname.clone(),
                }
            }
        }
        ValueKind::BuiltinObject { ops, state } if builtin_ops_is::<UnionTypeOps>(ops) => {
            ops.repr(state)
        }
        // A PEP 695 `TypeAliasType` member reprs as its name.
        ValueKind::PyInstance(instance)
            if instance.borrow().class.borrow().canonical_tag
                == Some(CanonicalClassTag::TypeAliasType) =>
        {
            instance
                .borrow()
                .attrs
                .get("__name__")
                .map_or_else(|| v.repr_raw(), |name| name.to_py_str())
        }
        _ => v.repr_raw(),
    }
}

/// Construct a `UnionType` value by combining `lhs` and `rhs`.
///
/// Flattens any `UnionType` components so `(int | str) | float` becomes
/// `int | str | float` rather than a nested union.  Deduplicates identical
/// type components (CPython: `int | int` returns `int`, not a `UnionType`).
/// When deduplication leaves a single component the component is returned
/// directly, exactly as CPython does (`int | int is int` is `True`).
pub fn make_union_type(lhs: Value, rhs: Value) -> Value {
    let mut components: Vec<Value> = Vec::new();
    collect_union_components(lhs, &mut components);
    collect_union_components(rhs, &mut components);
    // Deduplicate: keep only the first occurrence of each type identity
    // (`types.GenericAlias` members compare by value, CPython's
    // `dedup_and_flatten_args`).
    let mut deduped: Vec<Value> = Vec::with_capacity(components.len());
    for v in components {
        if !deduped.iter().any(|u| same_type_identity(u, &v)) {
            deduped.push(v);
        }
    }
    // If deduplication collapses to a single type, return it directly —
    // CPython: `int | int is int` is `True`.
    if deduped.len() == 1 {
        return deduped.into_iter().next().unwrap();
    }
    let args = Value::tuple(deduped);
    let state: Box<dyn Any> = Box::new(UnionTypeState { args });
    Value::builtin_object(UNION_TYPE_OPS, state)
}

/// Return `true` if `a` and `b` are the same type identity, used for
/// deduplication in union construction.
///
/// - `PyClass` identity: same `Rc` pointer (same class object).
/// - `BuiltinFunction` identity: same concrete function-object Rc.
fn same_type_identity(a: &Value, b: &Value) -> bool {
    if crate::generic_alias::is_generic_alias(a) && crate::generic_alias::is_generic_alias(b) {
        return a == b;
    }
    match (a.kind(), b.kind()) {
        (ValueKind::PyClass(ra), ValueKind::PyClass(rb)) => std::rc::Rc::ptr_eq(ra, rb),
        // PEP 695 aliases are distinct objects: identity decides.
        (ValueKind::PyInstance(ra), ValueKind::PyInstance(rb)) => std::rc::Rc::ptr_eq(ra, rb),
        (ValueKind::BuiltinFunction(_), ValueKind::BuiltinFunction(_)) => {
            match (a.as_function_rc(), b.as_function_rc()) {
                (Some(ra), Some(rb)) => std::rc::Rc::ptr_eq(ra, rb),
                _ => false,
            }
        }
        _ => false,
    }
}

/// Push all the leaf type components of `v` into `out`, unwrapping nested
/// `UnionType` values so the result stays flat.
fn collect_union_components(v: Value, out: &mut Vec<Value>) {
    if let ValueKind::BuiltinObject { ops, state } = v.kind()
        && builtin_ops_is::<UnionTypeOps>(ops)
    {
        let borrow = state.borrow();
        if let Some(s) = borrow.downcast_ref::<UnionTypeState>()
            && let ValueKind::Tuple(items) = s.args.kind()
        {
            for item in items.iter() {
                out.push(item.clone());
            }
            return;
        }
    }
    out.push(v);
}

/// True if `ops` is the concrete [`UnionTypeOps`] operations table.
#[inline]
pub fn is_union_type_ops(ops: &dyn BuiltinTypeOps) -> bool {
    builtin_ops_is::<UnionTypeOps>(ops)
}

/// True if `v` is a `UnionType` `BuiltinObject`.
pub fn is_union_type(v: &Value) -> bool {
    matches!(
        v.kind(),
        ValueKind::BuiltinObject { ops, .. } if is_union_type_ops(ops)
    )
}

/// Return the `__args__` tuple from a `UnionType` value, or `None` if `v`
/// is not a `UnionType`.
pub fn union_type_args(v: &Value) -> Option<Value> {
    if let ValueKind::BuiltinObject { ops, state } = v.kind()
        && builtin_ops_is::<UnionTypeOps>(ops)
    {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<UnionTypeState>()?;
        return Some(s.args.clone());
    }
    None
}
