//! `GenericAlias` value — returned by `list[int]`, `dict[str, int]`, etc.
//!
//! PEP 585 (Python 3.9+) lets you write `list[int]` instead of
//! `typing.List[int]`.  Built-in collection types expose `__class_getitem__`
//! as a classmethod; subscripting them creates a `types.GenericAlias` that
//! carries `(__origin__, __args__)` and has a human-readable repr.
//!
//! This module provides the pyrust equivalent as a `BuiltinTypeOps`
//! implementation backed by `GenericAliasState`.

use std::any::Any;
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_core::{
    BuiltinState, BuiltinTypeOps, CanonicalClassTag, PyClass, PyKey, Value, ValueKind,
    builtin_ops_is,
};

pub struct GenericAliasState {
    /// The origin type (e.g. the `list` class value).
    pub origin: Value,
    /// The type argument(s).  For a single-arg subscript (`list[int]`) this is
    /// a one-element tuple; for multi-arg (`dict[str, int]`) it is a two-(or
    /// more)-element tuple.  Matches CPython's `GenericAlias.__args__`.
    pub args: Value,
}

/// Operations table for one GenericAlias semantic family.
///
/// `typing.Union` needs order-independent equality and hashing, while ordinary
/// PEP 585 aliases are ordered. `collections.abc.Callable[[A, B], R]` is
/// CPython's `_CallableGenericAlias` subclass: ordered like a plain alias, but
/// rendered with its parameter list re-bracketed. Encoding the family in the
/// zero-sized operations type keeps the per-alias state to its two visible
/// `Value`s.
pub struct GenericAliasOps<const KIND: u8>;

/// Bit flag set on `KIND` when the alias is an unpacked PEP 646 alias
/// (`*list[int]`, `*tuple[int, str]`, produced by `next(iter(alias))`).
const UNPACKED_BIT: u8 = 4;
const BASE_MASK: u8 = 3;

/// A plain PEP 585 `types.GenericAlias`.
const PLAIN: u8 = 0;
/// The `typing.Union` / `typing.Optional` representation.
const TYPING_UNION: u8 = 1;
/// `collections.abc._CallableGenericAlias`.
const CALLABLE: u8 = 2;
/// The `typing.Literal[...]` representation (CPython's
/// `_LiteralGenericAlias`): members compare as an unordered set of
/// `(value, type(value))` pairs.
const TYPING_LITERAL: u8 = 3;

const PLAIN_UNPACKED: u8 = PLAIN | UNPACKED_BIT;
const CALLABLE_UNPACKED: u8 = CALLABLE | UNPACKED_BIT;

pub const GENERIC_ALIAS_OPS: &GenericAliasOps<PLAIN> = &GenericAliasOps;
const PLAIN_UNPACKED_ALIAS_OPS: &GenericAliasOps<PLAIN_UNPACKED> = &GenericAliasOps;
const TYPING_UNION_ALIAS_OPS: &GenericAliasOps<TYPING_UNION> = &GenericAliasOps;
const CALLABLE_ALIAS_OPS: &GenericAliasOps<CALLABLE> = &GenericAliasOps;
const CALLABLE_UNPACKED_ALIAS_OPS: &GenericAliasOps<CALLABLE_UNPACKED> = &GenericAliasOps;
const TYPING_LITERAL_ALIAS_OPS: &GenericAliasOps<TYPING_LITERAL> = &GenericAliasOps;
pub const TYPE_NAME: &str = "types.GenericAlias";

/// CPython 3.12.3 `types.GenericAlias` class-level member and getset descriptors.
pub const NATIVE_FIELDS: &[crate::native_field_descriptor::NativeFieldSpec] = &[
    crate::native_field_descriptor::NativeFieldSpec::member(
        crate::native_field_descriptor::NativeFieldDomain::GenericAlias,
        "__origin__",
        None,
    ),
    crate::native_field_descriptor::NativeFieldSpec::member(
        crate::native_field_descriptor::NativeFieldDomain::GenericAlias,
        "__args__",
        None,
    ),
    crate::native_field_descriptor::NativeFieldSpec::member(
        crate::native_field_descriptor::NativeFieldDomain::GenericAlias,
        "__unpacked__",
        None,
    ),
    crate::native_field_descriptor::NativeFieldSpec::getset(
        crate::native_field_descriptor::NativeFieldDomain::GenericAlias,
        "__parameters__",
        Some("Type variables in the GenericAlias."),
    ),
    crate::native_field_descriptor::NativeFieldSpec::getset(
        crate::native_field_descriptor::NativeFieldDomain::GenericAlias,
        "__typing_unpacked_tuple_args__",
        None,
    ),
];

#[inline(always)]
fn generic_alias_ops_kind(ops: &dyn BuiltinTypeOps) -> Option<u8> {
    if builtin_ops_is::<GenericAliasOps<PLAIN>>(ops) {
        Some(PLAIN)
    } else if builtin_ops_is::<GenericAliasOps<PLAIN_UNPACKED>>(ops) {
        Some(PLAIN_UNPACKED)
    } else if builtin_ops_is::<GenericAliasOps<TYPING_UNION>>(ops) {
        Some(TYPING_UNION)
    } else if builtin_ops_is::<GenericAliasOps<CALLABLE>>(ops) {
        Some(CALLABLE)
    } else if builtin_ops_is::<GenericAliasOps<CALLABLE_UNPACKED>>(ops) {
        Some(CALLABLE_UNPACKED)
    } else if builtin_ops_is::<GenericAliasOps<TYPING_LITERAL>>(ops) {
        Some(TYPING_LITERAL)
    } else {
        None
    }
}

#[inline(always)]
fn is_generic_alias_ops(ops: &dyn BuiltinTypeOps) -> bool {
    generic_alias_ops_kind(ops).is_some()
}

/// Plain and callable aliases compare with each other (CPython's
/// `ga_richcompare` accepts any `GenericAlias` subclass); a `typing.Union`
/// alias only compares with another union.
#[inline(always)]
const fn equality_family(kind: u8) -> u8 {
    let base = kind & BASE_MASK;
    if base == TYPING_UNION || base == TYPING_LITERAL {
        base
    } else {
        PLAIN
    }
}

#[inline(always)]
const fn is_unpacked_kind(kind: u8) -> bool {
    kind & UNPACKED_BIT != 0
}

impl<const KIND: u8> BuiltinTypeOps for GenericAliasOps<KIND> {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, state: &BuiltinState) -> String {
        let (origin, args) = {
            let borrow = state.borrow();
            let alias = borrow
                .downcast_ref::<GenericAliasState>()
                .expect("GenericAliasOps: bad state");
            (alias.origin.clone(), alias.args.clone())
        };
        render_generic_alias_parts(
            &origin,
            &args,
            KIND,
            &mut (),
            data_only_arg_repr,
            data_only_module_str,
        )
        .expect("the data-only GenericAlias renderer is infallible")
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<GenericAliasState>()?;
        match name {
            "__origin__" => Some(s.origin.clone()),
            "__args__" => Some(s.args.clone()),
            "__unpacked__" => Some(Value::bool_(is_unpacked_kind(KIND))),
            // `__parameters__` is the de-duplicated tuple of type variables
            // collected from `__args__` (CPython's `_Py_make_parameters`).
            // It is GenericAlias's own attribute and must not proxy to origin.
            "__parameters__" => Some(collect_parameters(&s.args)),
            "__typing_unpacked_tuple_args__" => {
                if is_unpacked_kind(KIND)
                    && matches!(
                        s.origin.kind(),
                        ValueKind::PyClass(cls)
                            if cls.borrow().canonical_tag == Some(CanonicalClassTag::Tuple)
                    )
                {
                    Some(s.args.clone())
                } else {
                    Some(Value::none())
                }
            }
            // `_UnionGenericAlias` instance state: CPython names a two-member
            // union containing `NoneType` "Optional" and leaves `_name` unset
            // (`None`) otherwise; `__name__` falls back to the origin's.
            "_name" if KIND == TYPING_UNION => {
                Some(optional_union_name(&s.args).map_or_else(Value::none, Value::string))
            }
            "__name__" | "__qualname__" if KIND == TYPING_UNION => {
                optional_union_name(&s.args).map(Value::string)
            }
            "_inst" if KIND == TYPING_UNION => Some(Value::bool_(true)),
            _ => None,
        }
    }

    fn has_method(&self, name: &str) -> bool {
        name == "__mro_entries__"
    }

    fn call_method(
        &self,
        state: &BuiltinState,
        name: &str,
        args: Vec<Value>,
        kwargs: &IndexMap<String, Value>,
    ) -> pyrust_core::Result<Value> {
        if name != "__mro_entries__" {
            return Err(pyrust_core::PyError::attribute_error(
                format!("'types.GenericAlias' object has no attribute '{name}'"),
                Some(name.to_string()),
                None,
            ));
        }
        if !kwargs.is_empty() {
            return Err(pyrust_core::type_err!(
                "GenericAlias.__mro_entries__() takes no keyword arguments"
            ));
        }
        if args.len() != 1 {
            return Err(pyrust_core::type_err!(
                "GenericAlias.__mro_entries__() takes exactly one argument ({} given)",
                args.len()
            ));
        }
        // `_GenericAlias.__mro_entries__`: a `_SpecialForm` origin
        // (`Union`, `Optional`, `Literal`) cannot be subclassed.
        if KIND == TYPING_UNION || KIND == TYPING_LITERAL {
            return Err(pyrust_core::type_err!(
                "Cannot subclass {}",
                self.repr(state)
            ));
        }
        let borrow = state.borrow();
        let alias = borrow
            .downcast_ref::<GenericAliasState>()
            .ok_or_else(|| pyrust_core::PyError::runtime("invalid GenericAlias state".into()))?;
        Ok(Value::tuple(vec![alias.origin.clone()]))
    }

    /// `list[int] == list[int]` must be `True` (CPython behaviour).
    ///
    /// Two `GenericAlias` values are equal iff their `__origin__` and
    /// `__args__` are equal.  `__origin__` uses `Value::eq` (pointer-identity
    /// for `PyClass` singletons); `__args__` is a tuple, so it recurses
    /// element-wise.  Any non-`GenericAlias` `other` compares unequal.
    ///
    /// `typing.Union` aliases are the exception: CPython compares them by
    /// `frozenset(self.__args__) == frozenset(other.__args__)`, so member
    /// order is irrelevant (`Union[int, str] == Union[str, int]`).  The
    /// flatten helper already de-dups args, so an order-insensitive
    /// element-wise comparison matches that frozenset semantics.
    fn eq(&self, state: &BuiltinState, other: &Value) -> bool {
        let borrow = state.borrow();
        let s = match borrow.downcast_ref::<GenericAliasState>() {
            Some(s) => s,
            None => return false,
        };
        // `_UnionGenericAlias.__eq__` also accepts a PEP 604 `types.UnionType`
        // (`Union[int, str] == int | str`), comparing the member sets.
        if KIND == TYPING_UNION
            && let Some(other_args) = crate::union_type::union_type_args(other)
        {
            return union_args_set_eq(&s.args, &other_args);
        }
        if let ValueKind::BuiltinObject {
            ops: other_ops,
            state: other_state,
        } = other.kind()
        {
            let Some(other_kind) = generic_alias_ops_kind(other_ops) else {
                return false;
            };
            if equality_family(other_kind) != equality_family(KIND) {
                return false;
            }
            if is_unpacked_kind(other_kind) != is_unpacked_kind(KIND) {
                return false;
            }
            let other_borrow = other_state.borrow();
            let other_s = match other_borrow.downcast_ref::<GenericAliasState>() {
                Some(s) => s,
                None => return false,
            };
            if s.origin != other_s.origin {
                return false;
            }
            if KIND == TYPING_UNION {
                return union_args_set_eq(&s.args, &other_s.args);
            }
            if KIND == TYPING_LITERAL {
                return literal_args_set_eq(&s.args, &other_s.args);
            }
            s.args == other_s.args
        } else {
            false
        }
    }

    /// `hash(list[int])` — CPython computes this as `hash(origin) ^ hash(args)`.
    ///
    /// `origin` is always a `PyClass` singleton; we use its `Rc` pointer as a
    /// stable integer.  `args` is a tuple of `PyClass` pointers; we hash each
    /// element pointer in turn.  This gives a hash consistent with `eq`: two
    /// aliases with the same singleton origin and equal args produce the same
    /// hash.  Returns `None` if any arg is unhashable (e.g. `list[[1,2,3]]`).
    fn hash(&self, state: &BuiltinState) -> Option<u64> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<GenericAliasState>()?;
        // `_UnionGenericAlias.__hash__` is `hash(frozenset(self.__args__))`,
        // exactly like `types.UnionType`, so the two union spellings that
        // compare equal also hash equal (`{int | str: 1}[Union[str, int]]`).
        if KIND == TYPING_UNION {
            return union_args_set_hash(&s.args);
        }
        let origin_hash = value_hash_u64(&s.origin)?;
        // `typing.Union` hashes its args as a `frozenset` (order-independent),
        // so `hash(Union[int, str]) == hash(Union[str, int])` and stays
        // consistent with the order-insensitive `eq` above.  XOR of the
        // per-element hashes is commutative, matching frozenset's semantics
        // (args are already de-duplicated by the flatten helper).
        let args_hash = if KIND == TYPING_UNION || KIND == TYPING_LITERAL {
            union_args_set_hash(&s.args)?
        } else {
            value_hash_u64(&s.args)?
        };
        let combined = origin_hash ^ args_hash;
        if is_unpacked_kind(KIND) {
            Some(combined ^ 0x9e37_79b9_7f4a_7c15)
        } else {
            Some(combined)
        }
    }

    /// `GenericAlias` values are hashable (when their args are) and can serve
    /// as dict/set keys.  Stores the shared `state` `Rc` in the `PyKey::Object`
    /// so that `Value::eq` dispatches back to our content-aware `eq` impl.
    fn to_key(&self, state: &BuiltinState) -> Option<PyKey> {
        let combined = self.hash(state)?;
        // Reconstruct a Value wrapping this same shared state so that
        // `PyKey::Object`'s `PartialEq` (`Value::eq`) dispatches back to
        // our `eq` impl and compares by content rather than by pointer.
        let ops: &'static dyn BuiltinTypeOps = match KIND {
            TYPING_UNION => TYPING_UNION_ALIAS_OPS,
            CALLABLE => CALLABLE_ALIAS_OPS,
            CALLABLE_UNPACKED => CALLABLE_UNPACKED_ALIAS_OPS,
            TYPING_LITERAL => TYPING_LITERAL_ALIAS_OPS,
            PLAIN_UNPACKED => PLAIN_UNPACKED_ALIAS_OPS,
            _ => GENERIC_ALIAS_OPS,
        };
        let value = Value::builtin_object_shared(ops, state.clone());
        Some(PyKey::Object {
            hash: combined,
            value,
        })
    }
}

/// Render a GenericAlias while delegating ordinary argument reprs to the
/// interpreter. The alias state is snapshotted before the callback runs, so a
/// user `__repr__` may safely re-enter the same alias.
pub fn render_generic_alias_with<C>(
    value: &Value,
    context: &mut C,
    render_other: fn(&mut C, &Value) -> pyrust_core::Result<String>,
    render_module_str: fn(&mut C, &Value) -> pyrust_core::Result<String>,
) -> pyrust_core::Result<String> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return Err(pyrust_core::PyError::runtime(
            "expected GenericAlias value".to_string(),
        ));
    };
    let Some(kind) = generic_alias_ops_kind(ops) else {
        return Err(pyrust_core::PyError::runtime(
            "expected GenericAlias value".to_string(),
        ));
    };
    let (origin, args) = {
        let borrow = state.borrow();
        let alias = borrow
            .downcast_ref::<GenericAliasState>()
            .ok_or_else(|| pyrust_core::PyError::runtime("invalid GenericAlias state".into()))?;
        (alias.origin.clone(), alias.args.clone())
    };
    render_generic_alias_parts(
        &origin,
        &args,
        kind,
        context,
        render_other,
        render_module_str,
    )
}

fn render_generic_alias_parts<C>(
    origin: &Value,
    args: &Value,
    kind: u8,
    context: &mut C,
    render_other: fn(&mut C, &Value) -> pyrust_core::Result<String>,
    render_module_str: fn(&mut C, &Value) -> pyrust_core::Result<String>,
) -> pyrust_core::Result<String> {
    // CPython applies the same class-qualifier spelling to a GenericAlias's
    // origin as to a PEP 585 class argument. The shared helper snapshots raw
    // class metadata before a non-string module invokes Python-visible str().
    let origin_name = match origin.kind() {
        ValueKind::PyClass(class) => repr_class_type_arg_with(
            class,
            ClassTypeArgReprStyle::Pep585,
            context,
            render_module_str,
        )?,
        // A PEP 695 `TypeAliasType` origin (`type Pair[T] = ...; Pair[int]`)
        // is a `PyInstance` carrying a `__name__` string; CPython reprs the
        // parameterized alias as `Pair[int]` using that name (issue #2779).
        ValueKind::PyInstance(rc) => rc
            .borrow()
            .attrs
            .get("__name__")
            .and_then(|n| n.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| pyrust_core::builtin_type_name(origin).into_owned()),
        _ => pyrust_core::builtin_type_name(origin).into_owned(),
    };

    let base_kind = kind & BASE_MASK;
    let unpacked_prefix = if is_unpacked_kind(kind) { "*" } else { "" };
    // `typing.Union[X, NoneType]` (exactly two args, one of them
    // `NoneType`) renders as `typing.Optional[X]`, mirroring CPython's
    // `_SpecialForm`/`_GenericAlias.__repr__` for unions.  The flatten
    // helper in `typing.rs` always lowers `Optional[...]` to a `Union`
    // origin, so this is the single place the `Optional` spelling is
    // reconstructed.
    let typing_union = base_kind == TYPING_UNION;
    if typing_union
        && let ValueKind::Tuple(items) = args.kind()
        && items.len() == 2
    {
        let none_pos = items.iter().position(is_none_type_class);
        if let Some(pos) = none_pos {
            let other = &items[1 - pos];
            return Ok(format!(
                "typing.Optional[{}]",
                repr_type_arg(
                    other,
                    false,
                    ClassTypeArgReprStyle::Typing,
                    context,
                    render_other,
                    render_module_str,
                )?
            ));
        }
    }

    let lower_none = origin_name.starts_with("typing.") && origin_name != "typing.Literal";
    let class_style = if origin_name.starts_with("typing.") {
        ClassTypeArgReprStyle::Typing
    } else {
        ClassTypeArgReprStyle::Pep585
    };

    // `_CallableGenericAlias.__repr__`: unless the alias is `[P, R]` with a
    // parameter expression `P`, re-bracket the flattened argument list as
    // `collections.abc.Callable[[A, B], R]` (the prefix is fixed in CPython).
    if base_kind == CALLABLE
        && let ValueKind::Tuple(items) = args.kind()
        && let Some((result, params)) = items.split_last()
        && !(items.len() == 2 && is_callable_param_expr(&items[0]))
    {
        let render = |context: &mut C, arg: &Value| {
            repr_type_arg(
                arg,
                false,
                class_style,
                context,
                render_other,
                render_module_str,
            )
        };
        let mut rendered = Vec::with_capacity(params.len());
        for param in params {
            rendered.push(render(context, param)?);
        }
        let result = render(context, result)?;
        return Ok(format!(
            "{unpacked_prefix}collections.abc.Callable[[{}], {result}]",
            rendered.join(", ")
        ));
    }

    let args_repr = match args.kind() {
        ValueKind::Tuple([]) => "()".to_string(),
        ValueKind::Tuple(items) => items
            .iter()
            .map(|arg| {
                repr_type_arg(
                    arg,
                    lower_none,
                    class_style,
                    context,
                    render_other,
                    render_module_str,
                )
            })
            .collect::<pyrust_core::Result<Vec<_>>>()?
            .join(", "),
        _ => repr_type_arg(
            args,
            lower_none,
            class_style,
            context,
            render_other,
            render_module_str,
        )?,
    };

    Ok(format!("{unpacked_prefix}{origin_name}[{args_repr}]"))
}

fn data_only_arg_repr(_context: &mut (), value: &Value) -> pyrust_core::Result<String> {
    if let ValueKind::PyInstance(instance) = value.kind()
        && let Some(name) = instance.borrow().attrs.get("__name__")
        && let Some(name) = name.as_str()
    {
        return Ok(name.to_string());
    }
    Ok(value.repr_raw())
}

fn data_only_module_str(_context: &mut (), value: &Value) -> pyrust_core::Result<String> {
    Ok(value.to_py_str())
}

/// True if `v` is the `NoneType` class singleton (the union component that
/// `None` lowers to). The immutable canonical tag prevents a user class named
/// `NoneType` from being mistaken for the runtime singleton.
fn is_none_type_class(v: &Value) -> bool {
    matches!(
        v.kind(),
        ValueKind::PyClass(class)
            if class.borrow().canonical_tag == Some(CanonicalClassTag::NoneType)
    )
}

/// `"Optional"` for a two-member union that contains `NoneType` (CPython's
/// `_UnionGenericAlias(..., name="Optional")`), otherwise `None`.
fn optional_union_name(args: &Value) -> Option<&'static str> {
    match args.kind() {
        ValueKind::Tuple(items) if items.len() == 2 && items.iter().any(is_none_type_class) => {
            Some("Optional")
        }
        _ => None,
    }
}

/// Produce the repr for a single type argument, matching how CPython formats
/// `GenericAlias.__repr__`.  For a class this is just the qualified name
/// (e.g. `"int"`, `"str"`).  For nested GenericAlias values (e.g.
/// `list[list[int]]`) it recursively produces `"list[int]"`.  For a
/// A canonical `TypeVar` uses its immutable variance metadata. Everything
/// else delegates to either interpreter-aware repr dispatch or the data-only
/// fallback selected by the caller.
fn repr_type_arg<C>(
    v: &Value,
    lower_none: bool,
    class_style: ClassTypeArgReprStyle,
    context: &mut C,
    render_other: fn(&mut C, &Value) -> pyrust_core::Result<String>,
    render_module_str: fn(&mut C, &Value) -> pyrust_core::Result<String>,
) -> pyrust_core::Result<String> {
    match v.kind() {
        // CPython's `ga_repr_item` special-cases `Ellipsis` to render `...`
        // rather than its bare repr (`Ellipsis`), so `tuple[int, ...]` prints
        // as `tuple[int, ...]` instead of `tuple[int, Ellipsis]`.
        ValueKind::Ellipsis => Ok("...".to_string()),
        // A bare `None` renders as `None` for PEP 585 builtin aliases
        // (`list[None]`) and `typing.Literal`, but lowers to `NoneType` for
        // every other `typing.*` special form, which substitutes `type(None)`
        // at construction (`typing.Final[None]` → `typing.Final[NoneType]`,
        // `Callable[[], None]` → `typing.Callable[[], NoneType]`).  The caller
        // sets `lower_none` accordingly (see the `lower_none` derivation in
        // `repr`); it carries that context down here and into Callable's
        // parameter list.
        ValueKind::None if lower_none => Ok("NoneType".to_string()),
        ValueKind::None => Ok("None".to_string()),
        ValueKind::PyClass(class) => {
            repr_class_type_arg_with(class, class_style, context, render_module_str)
        }
        // The parameter-list of a `Callable[[int, str], ret]` subscript is
        // stored as a `list` argument.  Render it as `[int, str]`, recursing
        // so each element uses its type repr (`int`, not `<class 'int'>`).  The
        // `lower_none` context propagates into the param list (Callable lowers
        // `None` in its parameters too) but not into nested aliases below.
        ValueKind::List(items) => {
            let inner = items
                .iter()
                .map(|arg| {
                    repr_type_arg(
                        arg,
                        lower_none,
                        class_style,
                        context,
                        render_other,
                        render_module_str,
                    )
                })
                .collect::<pyrust_core::Result<Vec<_>>>()?
                .join(", ");
            Ok(format!("[{inner}]"))
        }
        ValueKind::PyInstance(_) => {
            if let Some(rendered) = typevar_arg_repr(v) {
                return Ok(rendered);
            }
            render_other(context, v)
        }
        _ => render_other(context, v),
    }
}

/// Render a TypeVar argument without interpreter dispatch. TypeVar variance
/// attributes are immutable booleans, so this preserves `~T` / `+T` / `-T`
/// while never invoking an arbitrary user `__repr__` implementation.
pub fn typevar_arg_repr(value: &Value) -> Option<String> {
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let instance = instance.borrow();
    if instance.class.borrow().canonical_tag != Some(CanonicalClassTag::TypeVar) {
        return None;
    }
    let name = instance.attrs.get("__name__")?.as_str()?;
    let flag = |attr: &str| {
        instance
            .attrs
            .get(attr)
            .is_some_and(|value| matches!(value.kind(), ValueKind::Bool(true)))
    };
    let prefix = if flag("__infer_variance__") {
        ""
    } else if flag("__covariant__") {
        "+"
    } else if flag("__contravariant__") {
        "-"
    } else {
        "~"
    };
    Some(format!("{prefix}{name}"))
}

/// Which CPython class-argument spelling owns a generic alias repr.
#[derive(Clone, Copy)]
pub enum ClassTypeArgReprStyle {
    /// `types.GenericAlias` (`list[C]`): a `None` module falls back to the
    /// class repr, while every other module value qualifies `__qualname__`.
    Pep585,
    /// `typing` aliases: every module value, including `None`, qualifies the
    /// class `__qualname__`.
    Typing,
}

/// Render a class used as a generic-alias argument.
///
/// The class metadata is snapshotted before a non-string `__module__` is
/// delegated to Python-visible `str()` dispatch. This keeps user code outside
/// the class borrow while preserving the data-only path used by `repr_raw()`.
pub fn repr_class_type_arg_with<C>(
    class: &Rc<RefCell<PyClass>>,
    style: ClassTypeArgReprStyle,
    context: &mut C,
    render_module_str: fn(&mut C, &Value) -> pyrust_core::Result<String>,
) -> pyrust_core::Result<String> {
    let (module, name, qualname) = {
        let class = class.borrow();
        (
            class
                .attrs
                .get("__module__")
                .filter(|v| !crate::native_field_descriptor::is_native_field_descriptor(v))
                .cloned(),
            class.name.clone(),
            class.qualname.clone(),
        )
    };
    let Some(module) = module else {
        // Canonical builtin classes synthesize their `builtins` module at the
        // attribute layer rather than storing it in the raw class mapping.
        return Ok(qualname);
    };
    if matches!(style, ClassTypeArgReprStyle::Pep585) && module.is_none() {
        return Ok(format!("<class '{name}'>"));
    }
    let module = match raw_string_text(&module) {
        Some(module) => module,
        None => render_module_str(context, &module)?,
    };
    if module == "builtins" {
        Ok(qualname)
    } else {
        Ok(format!("{module}.{qualname}"))
    }
}

fn raw_string_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let instance = instance.borrow();
    if !class_chain_is_str(&instance.class) {
        return None;
    }
    instance
        .attrs
        .builtin_data()
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn class_chain_is_str(class: &Rc<RefCell<PyClass>>) -> bool {
    let class = class.borrow();
    class.canonical_tag == Some(CanonicalClassTag::Str)
        || class.base.as_ref().is_some_and(class_chain_is_str)
        || class.extra_bases.iter().any(class_chain_is_str)
}

/// Collect the type-variable parameters from a `GenericAlias`'s `__args__`,
/// de-duplicated and in first-seen order, matching CPython's
/// `_Py_make_parameters`.  A parameter is any argument that is "type-variable
/// like" — in pyrust a `TypeVar` is a `PyInstance` carrying a `__name__`
/// attribute (see `typing.rs`).  Nested `GenericAlias` arguments (e.g.
/// `dict[str, list[T]]`) contribute their own parameters recursively.  Plain
/// classes (`int`, `str`) and `Ellipsis` are not parameters.  Always returns a
/// tuple (empty for fully-concrete aliases like `list[int]`).
pub fn collect_parameters(args: &Value) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let items: Vec<Value> = match args.kind() {
        ValueKind::Tuple(items) => items.to_vec(),
        _ => vec![args.clone()],
    };
    for item in items {
        match item.kind() {
            // Nested GenericAlias: pull its parameters in.
            ValueKind::BuiltinObject { ops, state } if is_generic_alias_ops(ops) => {
                let borrow = state.borrow();
                if let Some(s) = borrow.downcast_ref::<GenericAliasState>()
                    && let ValueKind::Tuple(nested) = collect_parameters(&s.args).kind()
                {
                    for p in nested.iter() {
                        push_unique(&mut out, p.clone());
                    }
                }
            }
            // `Callable[[T], int]` keeps its parameter list as a `list`
            // argument; its type variables are parameters too (issue #3326).
            ValueKind::List(items) => {
                if let ValueKind::Tuple(nested) =
                    collect_parameters(&Value::tuple(items.to_vec())).kind()
                {
                    for p in nested.iter() {
                        push_unique(&mut out, p.clone());
                    }
                }
            }
            // A TypeVar / ParamSpec / TypeVarTuple is a type parameter.
            ValueKind::PyInstance(inst_rc) if is_type_parameter_class(&inst_rc.borrow().class) => {
                push_unique(&mut out, item.clone());
            }
            // A generic PEP 695 alias (`type B[T] = ...`) contributes its
            // declared type parameters (`list[B].__parameters__ == (T,)`).
            ValueKind::PyInstance(inst_rc)
                if inst_rc.borrow().class.borrow().canonical_tag
                    == Some(CanonicalClassTag::TypeAliasType) =>
            {
                if let Some(params) = inst_rc.borrow().attrs.get("__type_params__")
                    && let ValueKind::Tuple(nested) = params.kind()
                {
                    for p in nested.iter() {
                        push_unique(&mut out, p.clone());
                    }
                }
            }
            // Wrapper aliases such as `typing._UnpackGenericAlias` expose their
            // collected parameters via `__parameters__`.
            ValueKind::PyInstance(inst_rc) => {
                if let Some(params) = inst_rc.borrow().attrs.get("__parameters__")
                    && let ValueKind::Tuple(nested) = params.kind()
                {
                    for p in nested.iter() {
                        push_unique(&mut out, p.clone());
                    }
                }
            }
            _ => {}
        }
    }
    Value::tuple(out)
}

/// True for the classes of `TypeVar`, `ParamSpec` and `TypeVarTuple`.
fn is_type_parameter_class(class: &Rc<RefCell<PyClass>>) -> bool {
    matches!(
        class.borrow().canonical_tag,
        Some(
            CanonicalClassTag::TypeVar
                | CanonicalClassTag::ParamSpec
                | CanonicalClassTag::TypeVarTuple
        )
    )
}

/// Append `v` to `out` only if no element already equal to it is present
/// (preserving first-seen order), matching CPython's tuple-dedup in
/// `_Py_make_parameters`.
fn push_unique(out: &mut Vec<Value>, v: Value) {
    if !out.contains(&v) {
        out.push(v);
    }
}

/// Compute a `u64` hash for a `Value` for use in `GenericAlias` key
/// construction.
///
/// Uses `Value::to_key` for types that have a natural `PyKey` (int, str,
/// tuple, frozenset, …), falling back to Rc pointer identity for `PyClass`
/// singletons (which have no `PyKey` because they are not hashable at the
/// Python level under the old design — but `type` objects *are* hashable in
/// CPython and are always singletons in pyrust, so pointer hash is stable and
/// consistent with identity-based `Value::eq`).
///
/// Returns `None` if the value is genuinely unhashable (e.g. a list).
fn value_hash_u64(v: &Value) -> Option<u64> {
    if let Some(key) = v.to_key() {
        let mut h = DefaultHasher::new();
        key.hash(&mut h);
        return Some(h.finish());
    }
    // PyClass: use the Rc pointer address as a stable hash.  Two `PyClass`
    // values with the same address are the same singleton (pointer equality is
    // the `Value::eq` definition for PyClass, line 2810 of pyrust-core).
    if let ValueKind::PyClass(rc) = v.kind() {
        let ptr = std::rc::Rc::as_ptr(rc) as u64;
        let mut h = DefaultHasher::new();
        ptr.hash(&mut h);
        return Some(h.finish());
    }
    // A `TypeVar` / `ParamSpec` member hashes by identity (`object.__hash__`),
    // consistent with the identity `Value::eq` the data-only set compare uses.
    if let ValueKind::PyInstance(rc) = v.kind() {
        let mut h = DefaultHasher::new();
        (std::rc::Rc::as_ptr(rc) as usize).hash(&mut h);
        return Some(h.finish());
    }
    // A legacy `BuiltinFunction` type token (`type(iter([]))`): identity hash.
    if matches!(v.kind(), ValueKind::BuiltinFunction(_))
        && let Some(function) = v.as_function_rc()
    {
        let mut h = DefaultHasher::new();
        (std::rc::Rc::as_ptr(function) as usize).hash(&mut h);
        return Some(h.finish());
    }
    // Tuple of PyClass pointers (the args tuple).
    if let ValueKind::Tuple(items) = v.kind() {
        let mut h = DefaultHasher::new();
        items.len().hash(&mut h);
        for item in items.iter() {
            value_hash_u64(item)?.hash(&mut h);
        }
        return Some(h.finish());
    }
    None
}

/// Return whether `v` is a `types.GenericAlias` value owned by this module.
///
/// The concrete Rust operations type is stable even though `type_name()` is
/// presentation metadata.
#[inline]
pub fn is_generic_alias(v: &Value) -> bool {
    matches!(
        v.kind(),
        ValueKind::BuiltinObject { ops, .. } if is_generic_alias_ops(ops)
    )
}

/// If `v` is a `GenericAlias`, return a clone of its `__origin__`.
///
/// Used by the interpreter's call path (issue #2133): calling a `GenericAlias`
/// (`list[int](x)`) delegates to the origin (`list(x)`), which requires
/// interpreter access to run the origin's constructor — so the interpreter
/// asks for the origin here and re-dispatches the call itself.
pub fn as_generic_alias_origin(v: &Value) -> Option<Value> {
    if let ValueKind::BuiltinObject { ops, state } = v.kind()
        && is_generic_alias_ops(ops)
    {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<GenericAliasState>()?;
        return Some(s.origin.clone());
    }
    None
}

/// Read a `GenericAlias`'s `(origin, args)` pair, if `v` is one.
///
/// Used by the `typing` module's `Union`/`Optional` flatten helper, which
/// needs to splice a nested alias's `__args__` into the outer union.
pub fn as_generic_alias_origin_args(v: &Value) -> Option<(Value, Value)> {
    if let ValueKind::BuiltinObject { ops, state } = v.kind()
        && is_generic_alias_ops(ops)
    {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<GenericAliasState>()?;
        return Some((s.origin.clone(), s.args.clone()));
    }
    None
}

/// Read the `__args__` tuple of a `typing.Union[...]` alias, if `v` is one.
///
/// Returns `Some(args_tuple)` only when `v` is a `GenericAlias` whose origin is
/// the `typing.Union` special-form class (`get_origin(v) is Union`).  Used by
/// the `isinstance`/`issubclass` builtins to treat `typing.Union[int, str]`
/// like the tuple `(int, str)`, matching CPython 3.12.
pub fn as_typing_union_args(v: &Value) -> Option<Value> {
    if let ValueKind::BuiltinObject { ops, state } = v.kind()
        && builtin_ops_is::<GenericAliasOps<TYPING_UNION>>(ops)
    {
        let borrow = state.borrow();
        let alias = borrow.downcast_ref::<GenericAliasState>()?;
        return Some(alias.args.clone());
    }
    None
}

/// Order-insensitive equality of two `Union` arg tuples, mirroring CPython's
/// `frozenset(a.__args__) == frozenset(b.__args__)`.  The flatten helper
/// de-dups args, so equal length plus every member of `a` present in `b` is a
/// faithful set comparison.
pub fn union_args_set_eq(a: &Value, b: &Value) -> bool {
    match (a.kind(), b.kind()) {
        (ValueKind::Tuple(xs), ValueKind::Tuple(ys)) => {
            xs.len() == ys.len() && xs.iter().all(|x| ys.iter().any(|y| x == y))
        }
        _ => a == b,
    }
}

/// Whether two `Literal` members have the same type, the `type(value)` half
/// of CPython's `_value_and_type_iter` pairs (`Literal[1] != Literal[True]`).
fn same_literal_type(a: &Value, b: &Value) -> bool {
    match (a.kind(), b.kind()) {
        (ValueKind::Bool(_), ValueKind::Bool(_))
        | (ValueKind::Int(_) | ValueKind::BigInt(_), ValueKind::Int(_) | ValueKind::BigInt(_))
        | (ValueKind::Float(_), ValueKind::Float(_))
        | (ValueKind::Str(_), ValueKind::Str(_))
        | (ValueKind::None, ValueKind::None) => true,
        (ValueKind::PyInstance(x), ValueKind::PyInstance(y)) => {
            Rc::ptr_eq(&x.borrow().class, &y.borrow().class)
        }
        (ValueKind::Bool(_), _) | (_, ValueKind::Bool(_)) => false,
        (ValueKind::Int(_) | ValueKind::BigInt(_), _)
        | (_, ValueKind::Int(_) | ValueKind::BigInt(_)) => false,
        _ => std::mem::discriminant(&a.kind()) == std::mem::discriminant(&b.kind()),
    }
}

/// Order-insensitive equality of two `Literal` arg tuples, mirroring CPython's
/// `set(_value_and_type_iter(a)) == set(_value_and_type_iter(b))`.  The
/// constructor de-duplicates members, so equal length plus every member of
/// `a` present (with the same type) in `b` is a faithful set comparison.
fn literal_args_set_eq(a: &Value, b: &Value) -> bool {
    match (a.kind(), b.kind()) {
        (ValueKind::Tuple(xs), ValueKind::Tuple(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .all(|x| ys.iter().any(|y| x == y && same_literal_type(x, y)))
        }
        _ => a == b,
    }
}

/// Whether `a` and `b` are the same `Literal` member (`a == b` and the same
/// type), used to de-duplicate `Literal[...]` arguments.
pub fn literal_members_equal(a: &Value, b: &Value) -> bool {
    a == b && same_literal_type(a, b)
}

/// Order-independent hash of a `Union` arg tuple, consistent with
/// `union_args_set_eq`.  XOR of the per-element hashes is commutative, matching
/// the `frozenset(args)` hash CPython uses.  Returns `None` if any arg is
/// unhashable.
pub fn union_args_set_hash(args: &Value) -> Option<u64> {
    match args.kind() {
        ValueKind::Tuple(items) => {
            let mut acc: u64 = 0;
            for item in items.iter() {
                acc ^= value_hash_u64(item)?;
            }
            Some(acc)
        }
        _ => value_hash_u64(args),
    }
}

/// Construct a `GenericAlias` value.
///
/// `origin` should be the subscripted class value.
/// `args` should be a tuple of type arguments (always a tuple, even for a
/// single argument — matches CPython's `GenericAlias.__args__` contract).
pub fn generic_alias(origin: Value, args: Value) -> Value {
    let state: Box<dyn Any> = Box::new(GenericAliasState { origin, args });
    Value::builtin_object(GENERIC_ALIAS_OPS, state)
}

/// Construct an unpacked copy (`*alias`, PEP 646) of a `GenericAlias`.
pub fn generic_alias_unpacked(v: &Value) -> Option<Value> {
    let ValueKind::BuiltinObject { ops, state } = v.kind() else {
        return None;
    };
    let kind = generic_alias_ops_kind(ops)?;
    let (origin, args) = {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<GenericAliasState>()?;
        (s.origin.clone(), s.args.clone())
    };
    let new_state: Box<dyn Any> = Box::new(GenericAliasState { origin, args });
    let new_ops: &'static dyn BuiltinTypeOps = match kind & BASE_MASK {
        CALLABLE => CALLABLE_UNPACKED_ALIAS_OPS,
        _ => PLAIN_UNPACKED_ALIAS_OPS,
    };
    Some(Value::builtin_object(new_ops, new_state))
}

/// Whether `v` is an unpacked PEP 646 `GenericAlias` (`*tuple[int, str]`).
pub fn is_unpacked_generic_alias(v: &Value) -> bool {
    matches!(
        v.kind(),
        ValueKind::BuiltinObject { ops, .. }
            if generic_alias_ops_kind(ops).is_some_and(is_unpacked_kind)
    )
}

/// Construct the internal alias representation owned by
/// `typing.Union`/`typing.Optional`.
///
/// The typing module has already resolved the canonical Union class for its
/// active generation, so it selects Union equality/hash semantics explicitly.
/// Keeping this separate from [`generic_alias`] avoids stdlib identity lookups
/// on every ordinary PEP 585 alias construction.
pub fn typing_union_alias(origin: Value, args: Value) -> Value {
    let state: Box<dyn Any> = Box::new(GenericAliasState { origin, args });
    Value::builtin_object(TYPING_UNION_ALIAS_OPS, state)
}

/// Construct the internal alias representation owned by `typing.Literal`
/// (CPython's `_LiteralGenericAlias`): order-insensitive equality and hash.
pub fn typing_literal_alias(origin: Value, args: Value) -> Value {
    let state: Box<dyn Any> = Box::new(GenericAliasState { origin, args });
    Value::builtin_object(TYPING_LITERAL_ALIAS_OPS, state)
}

/// Whether `v` is a `typing.Literal[...]` alias.
pub fn is_typing_literal_alias(v: &Value) -> bool {
    matches!(
        v.kind(),
        ValueKind::BuiltinObject { ops, .. } if builtin_ops_is::<GenericAliasOps<TYPING_LITERAL>>(ops)
    )
}

/// Construct a `collections.abc._CallableGenericAlias` value.
///
/// `args` is the already-flattened argument tuple (`(A, B, R)` for
/// `Callable[[A, B], R]`, `(..., R)` for `Callable[..., R]`); the caller owns
/// CPython's argument validation.
pub fn callable_generic_alias(origin: Value, args: Value) -> Value {
    let state: Box<dyn Any> = Box::new(GenericAliasState { origin, args });
    Value::builtin_object(CALLABLE_ALIAS_OPS, state)
}

/// Whether `v` is a `collections.abc._CallableGenericAlias` value.
#[inline]
pub fn is_callable_generic_alias(v: &Value) -> bool {
    matches!(
        v.kind(),
        ValueKind::BuiltinObject { ops, .. }
            if builtin_ops_is::<GenericAliasOps<CALLABLE>>(ops)
                || builtin_ops_is::<GenericAliasOps<CALLABLE_UNPACKED>>(ops)
    )
}

// Thread-local justification:
// (a) Why `thread_local!`: Stores the `!Send` `Weak<RefCell<PyClass>>`
//     identity of `collections.abc._CallableGenericAlias`, so `type()` can
//     report it without this crate importing the owning module.
// (b) Multi-interpreter / multi-threaded impact: interpreters on one GIL group
//     share the `collections.abc` class objects, so they share this identity;
//     separate threads register their own class.
pyrust_core::gil_local! {
    static CALLABLE_ALIAS_CLASS: RefCell<Option<std::rc::Weak<RefCell<PyClass>>>> =
        const { RefCell::new(None) };
}

/// Record the class `type()` reports for a callable alias.
pub fn register_callable_alias_class(class: &Rc<RefCell<PyClass>>) {
    CALLABLE_ALIAS_CLASS.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(class)));
}

/// The registered `_CallableGenericAlias` class when `v` is a callable alias.
pub fn callable_alias_class_of(v: &Value) -> Option<Rc<RefCell<PyClass>>> {
    if !is_callable_generic_alias(v) {
        return None;
    }
    CALLABLE_ALIAS_CLASS.with(|slot| slot.borrow().as_ref().and_then(std::rc::Weak::upgrade))
}

// Thread-local justification:
// (a) Why `thread_local!`: Stores the `!Send` `Weak<RefCell<PyClass>>`
//     identity of `typing._UnionGenericAlias`, so `type(Union[int, str])` can
//     report it without this crate importing `typing`.
// (b) Multi-interpreter / multi-threaded impact: the newest `typing` import
//     on a thread owns the class; separate threads register their own.
pyrust_core::gil_local! {
    static UNION_ALIAS_CLASS: RefCell<Option<std::rc::Weak<RefCell<PyClass>>>> =
        const { RefCell::new(None) };
}

/// Record the class `type()` reports for a `typing.Union[...]` alias.
pub fn register_union_alias_class(class: &Rc<RefCell<PyClass>>) {
    UNION_ALIAS_CLASS.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(class)));
}

/// The registered `typing._UnionGenericAlias` class when `v` is a
/// `typing.Union[...]` / `typing.Optional[...]` alias.
pub fn union_alias_class_of(v: &Value) -> Option<Rc<RefCell<PyClass>>> {
    as_typing_union_args(v)?;
    UNION_ALIAS_CLASS.with(|slot| slot.borrow().as_ref().and_then(std::rc::Weak::upgrade))
}

/// CPython's `_collections_abc._is_param_expr` for the data-only cases the
/// renderer can decide: `...`, a parameter list, a `typing.ParamSpec`, or a
/// `typing.Concatenate[...]` alias.
pub fn is_callable_param_expr(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Ellipsis | ValueKind::List(_) => true,
        ValueKind::PyInstance(instance) => {
            let instance = instance.borrow();
            let class = instance.class.borrow();
            class.canonical_tag == Some(CanonicalClassTag::ParamSpec)
                || (class.name == "_ConcatenateGenericAlias"
                    && class
                        .attrs
                        .get("__module__")
                        .and_then(Value::as_str)
                        .is_some_and(|module| module == "typing"))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pyrust_core::PyClass;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn test_class(name: &str) -> Rc<RefCell<PyClass>> {
        Rc::new(RefCell::new(PyClass::new(
            name,
            name,
            None,
            IndexMap::new(),
        )))
    }

    #[test]
    fn generic_alias_state_remains_two_nanboxed_values() {
        assert_eq!(
            std::mem::size_of::<GenericAliasState>(),
            2 * std::mem::size_of::<Value>()
        );
    }

    #[test]
    fn only_typing_owned_union_aliases_use_order_independent_semantics() {
        let origin = Value::py_class(test_class("Union"));
        let forward_args = Value::tuple(vec![
            Value::py_class(test_class("int")),
            Value::py_class(test_class("str")),
        ]);
        let ValueKind::Tuple(forward_items) = forward_args.kind() else {
            unreachable!("constructed tuple");
        };
        let reverse_args = Value::tuple(vec![forward_items[1].clone(), forward_items[0].clone()]);

        let direct = generic_alias(origin.clone(), forward_args.clone());
        let direct_reversed = generic_alias(origin.clone(), reverse_args.clone());
        assert!(direct != direct_reversed);
        assert!(as_typing_union_args(&direct).is_none());

        let typing = typing_union_alias(origin.clone(), forward_args);
        let typing_reversed = typing_union_alias(origin, reverse_args.clone());
        assert!(typing == typing_reversed);
        assert_eq!(as_typing_union_args(&typing_reversed), Some(reverse_args));
    }
}
