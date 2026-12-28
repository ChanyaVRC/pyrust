// `typing` module — 100% native Rust port of CPython 3.12.3's
// `Lib/typing.py` (issues #2516, #3326, #3553); no Python source is injected.
//
// ## Layout
//
// This file is the only registration surface (the module macro); every body
// is a one-line delegation to a private module under `bodies/typing/`:
//
// - `generation`: interpreter-free weak registries that tie the synthetic
//   classes (`Any`, `_GenericAlias`, `Protocol`, the special-form and legacy
//   alias classes, the macro-declared classes) to one imported `typing`
//   generation.  CPython keeps `Generic` stable across a re-import and
//   recreates everything else.
// - `aliases`: alias construction and normalisation (`Union` / `Optional`
//   flattening, `ClassVar` / `Final` / `Literal` subscription, `Generic[...]`
//   aliases, legacy `List` / `Dict` / ... classes).
// - `special_aliases`: `_SpecialGenericAlias` (`Iterable`, `Mapping`, ...)
//   and `_GenericAlias` dunders, `_type_check`, `copy_with`.
// - `forms`: `_SpecialForm` (`Self`, `Never`, `Required`, `Unpack`,
//   `Concatenate`, ...), `Annotated` / `_AnnotatedAlias`,
//   `_UnpackGenericAlias`.
// - `forward_ref`: `ForwardRef`.
// - `hints`: `get_origin`, `get_args`, `get_type_hints`, `_eval_type`.
// - `decorators`: `cast`, `overload` and its registry, `final`, `override`,
//   `no_type_check`, `dataclass_transform`, `reveal_type`, `assert_*`.
// - `new_type`: `NewType`.
// - `structural`: `NamedTuple` and `TypedDict` (`_TypedDictMeta`).
// - `protocols`: `Protocol` bookkeeping, `runtime_checkable`, the
//   `Supports*` protocols and the `IO` / `BinaryIO` / `TextIO` classes.
// - `members`: `post_load_init`, which assembles the module namespace.
// - `args` (CPython `def` argument binding), `support` (interpreter
//   plumbing), `docs` (CPython's docstrings).
//
// PyRust keeps some representations of its own: `Union[...]`,
// `Optional[...]`, `ClassVar[...]`, `Final[...]`, `Literal[...]` and the
// legacy `List[...]` / `Dict[...]` / `Type[...]` aliases are
// `types.GenericAlias` values whose origin is a `typing` sentinel class;
// `NamedTuple` / `TypedDict` are marker classes routed through the runtime's
// class-construction adapter.  `get_origin` / `get_args` / `get_type_hints`
// report CPython's observable results for them.
//
// Reference: <https://docs.python.org/3.12/library/typing.html>

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::builtin_args::PyValueRef;
use crate::value::{PyInstance, Value, ValueKind};
use pyrust_derive::pyrust_module;

#[path = "typing/aliases.rs"]
mod aliases;
#[path = "typing/args.rs"]
mod args;
#[path = "typing/decorators.rs"]
mod decorators;
#[path = "typing/docs.rs"]
mod docs;
#[path = "typing/forms.rs"]
mod forms;
#[path = "typing/forward_ref.rs"]
mod forward_ref;
#[path = "typing/generation.rs"]
mod generation;
#[path = "typing/hints.rs"]
mod hints;
#[path = "typing/members.rs"]
mod members;
#[path = "typing/new_type.rs"]
mod new_type;
#[path = "typing/protocols.rs"]
mod protocols;
#[path = "typing/special_aliases.rs"]
mod special_aliases;
#[path = "typing/structural.rs"]
mod structural;
#[path = "typing/subst.rs"]
mod subst;
#[path = "typing/support.rs"]
mod support;
#[cfg(test)]
#[path = "typing/tests.rs"]
mod tests;

pub(crate) use aliases::legacy_alias_delegate;
pub(crate) use generation::{is_protocol_marker_class, is_protocol_subclass};
pub(crate) use members::post_load_init;
pub(crate) use special_aliases::is_typing_generic_alias;
pub(crate) use special_aliases::native_attr;
pub(crate) use special_aliases::union_substituted_members;
pub(crate) use subst::generic_alias_getitem;

enum MappingProxySubscriptPolicy {
    Accept,
    Reject(&'static str),
}

/// Return the CPython mapping-slot policy for synthetic bare `typing` values.
///
/// PyRust represents these values differently from CPython, so their visible
/// class shape cannot by itself model `PyMapping_Check` or its error type name
/// at this boundary.
fn mapping_proxy_policy(value: &Value) -> Option<MappingProxySubscriptPolicy> {
    let ValueKind::PyClass(class) = value.kind() else {
        return None;
    };
    if generation::is_exact_native_class(generation::NativeClass::Annotated, class) {
        return Some(MappingProxySubscriptPolicy::Reject("type"));
    }
    if generation::is_legacy_alias_class(class) || generation::is_special_form_class(class) {
        return Some(MappingProxySubscriptPolicy::Accept);
    }
    None
}

pub(crate) fn mapping_proxy_subscript_policy(value: &Value) -> Option<bool> {
    match mapping_proxy_policy(value) {
        Some(MappingProxySubscriptPolicy::Accept) => Some(true),
        Some(MappingProxySubscriptPolicy::Reject(_)) => Some(false),
        None => None,
    }
}

pub(crate) fn mapping_proxy_rejection_type_name(value: &Value) -> Option<&'static str> {
    match mapping_proxy_policy(value) {
        Some(MappingProxySubscriptPolicy::Reject(type_name)) => Some(type_name),
        Some(MappingProxySubscriptPolicy::Accept) | None => None,
    }
}

/// The docstring of a native `typing` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("typing.")?;
    if name.contains('.') {
        return None;
    }
    docs::member(name).map(Some)
}

pyrust_module! {
    constants {
        // PEP 585: deprecated aliases for built-in types (CPython's
        // `_SpecialGenericAlias`), distinct from the builtins and spelled
        // `typing.List` / `typing.List[int]`.  The first constant starts a
        // fresh module generation; subsequent constants use it.
        "List"      => aliases::start_generation_legacy_alias_value("List"),
        "Dict"      => aliases::legacy_alias_value("Dict"),
        "Set"       => aliases::legacy_alias_value("Set"),
        "FrozenSet" => aliases::legacy_alias_value("FrozenSet"),
        "Tuple"     => aliases::legacy_alias_value("Tuple"),
        // `class Any(metaclass=_AnyMeta)`: subclassable since 3.11.
        "Any"   => aliases::any_class_value(),
        // `_GenericAlias`, `_SpecialGenericAlias`, `_DeprecatedGenericAlias`
        // are recreated with their owning module generation.
        "_GenericAlias" => Value::py_class(generation::current_generic_alias_class()),
        "_SpecialGenericAlias" => Value::py_class(generation::current_special_generic_alias_class()),
        "_DeprecatedGenericAlias" => Value::py_class(generation::current_deprecated_generic_alias_class()),
        // Subscriptable special forms: classes whose `__class_getitem__`
        // owns the subscript normalisation.
        "Optional" => aliases::class_value_for("Optional"),
        "Union"    => aliases::class_value_for("Union"),
        "Callable" => aliases::class_value_for("Callable"),
        "ClassVar" => aliases::class_value_for("ClassVar"),
        "Final"    => aliases::class_value_for("Final"),
        "Literal"  => aliases::class_value_for("Literal"),
        "Type"     => aliases::legacy_alias_value("Type"),
        // `Generic` and `Protocol` are real classes usable as bases.
        "Generic"  => Value::py_class(generation::current_generic_class()),
        "Protocol" => Value::py_class(generation::current_protocol_class()),
        // Module-generation markers usable as class bases and functional
        // factories, routed by the runtime's class-construction adapter.
        "NamedTuple" => Value::py_class(generation::current_namedtuple_marker_class()),
        "TypedDict" => Value::py_class(generation::current_typeddict_marker_class()),
        // Constant that's True when type checking, but False here.
        "TYPE_CHECKING" => Value::bool_(false),
    }

    // ── Any ──────────────────────────────────────────────────────────────────

    #[py_name = "_AnyMeta.__instancecheck__"]
    fn any_meta_instancecheck(args) -> Result<Value> { aliases::any_meta_instancecheck(_interp, args) }

    #[py_name = "_AnyMeta.__repr__"]
    fn any_meta_repr(args) -> Result<Value> { aliases::any_meta_repr(_interp, args) }

    #[py_name = "Any.__new__"]
    fn any_new(args) -> Result<Value> { aliases::any_new(_interp, args) }

    // ── _TypingAlias ─────────────────────────────────────────────────────────

    #[py_name = "_TypingAlias.__init__"]
    fn typing_alias_init(args) -> Result<Value> {
        let _ = (_interp, args);
        Ok(Value::none())
    }

    #[py_name = "_TypingAlias.__repr__"]
    fn typing_alias_repr(args) -> Result<Value> {
        let _ = _interp;
        let inst = expect_self(args, FN_NAME)?;
        let borrow = inst.borrow();
        let form = borrow
            .attrs
            .get("_form")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "_TypingAlias".to_string());
        let args_repr = borrow
            .attrs
            .get("_args")
            .map(|v| v.repr_raw())
            .unwrap_or_else(|| "...".to_string());
        Ok(Value::string(format!("typing.{form}[{args_repr}]")))
    }

    #[py_name = "_TypingAlias.__class_getitem__"]
    fn typing_alias_class_getitem(args) -> Result<Value> {
        let _ = _interp;
        let subscript = args.get(1).map(|a| a.value.clone()).unwrap_or_else(Value::none);
        Ok(aliases::make_typing_alias("_TypingAlias", subscript))
    }

    // ── _GenericAlias / _BaseGenericAlias ────────────────────────────────────

    #[py_name = "_GenericAlias.__init__"]
    fn generic_alias_init(args) -> Result<Value> {
        let _ = (_interp, args);
        Ok(Value::none())
    }

    /// `Stack[int](...)` / `typing.Deque[int]()` construct the origin
    /// (CPython's `_BaseGenericAlias.__call__`).
    #[py_name = "_BaseGenericAlias.__call__"]
    fn base_alias_call(args) -> Result<Value> { special_aliases::base_call(_interp, args) }

    #[py_name = "_GenericAlias.__repr__"]
    fn generic_alias_repr(args) -> Result<Value> { special_aliases::generic_repr(_interp, args) }

    #[py_name = "_GenericAlias.__mro_entries__"]
    fn generic_alias_mro_entries(args) -> Result<Value> {
        let instance = expect_self(args, FN_NAME)?;
        aliases::generic_alias_mro_entries(_interp, &instance, args)
    }

    #[py_name = "_GenericAlias.__getitem__"]
    fn generic_alias_getitem(args) -> Result<Value> { special_aliases::generic_getitem(_interp, args) }

    #[py_name = "_GenericAlias.__eq__"]
    fn generic_alias_eq(args) -> Result<Value> { special_aliases::generic_eq(_interp, args) }

    #[py_name = "_GenericAlias.__hash__"]
    fn generic_alias_hash(args) -> Result<Value> { special_aliases::generic_hash(_interp, args) }

    #[py_name = "_GenericAlias.__subclasscheck__"]
    fn generic_alias_subclasscheck(args) -> Result<Value> { special_aliases::generic_subclasscheck(_interp, args) }

    #[py_name = "_GenericAlias.copy_with"]
    fn generic_alias_copy_with(args) -> Result<Value> { special_aliases::copy_with_method(_interp, args) }

    #[py_name = "_BaseGenericAlias.__or__"]
    fn base_alias_or(args) -> Result<Value> { special_aliases::base_or(_interp, args) }

    #[py_name = "_BaseGenericAlias.__ror__"]
    fn base_alias_ror(args) -> Result<Value> { special_aliases::base_ror(_interp, args) }

    #[py_name = "_BaseGenericAlias.__getattr__"]
    fn base_alias_getattr(args) -> Result<Value> { special_aliases::base_getattr(_interp, args) }

    // ── _SpecialGenericAlias (`typing.Iterable`, …) ──────────────────────────

    #[py_name = "_SpecialGenericAlias.__init__"]
    fn special_alias_init(args) -> Result<Value> { special_aliases::special_init(_interp, args) }

    #[py_name = "_SpecialGenericAlias.__repr__"]
    fn special_alias_repr(args) -> Result<Value> { special_aliases::special_repr(_interp, args) }

    #[py_name = "_SpecialGenericAlias.__reduce__"]
    fn special_alias_reduce(args) -> Result<Value> { special_aliases::special_reduce(_interp, args) }

    #[py_name = "_SpecialGenericAlias.__getitem__"]
    fn special_alias_getitem(args) -> Result<Value> { special_aliases::special_getitem(_interp, args) }

    #[py_name = "_SpecialGenericAlias.__mro_entries__"]
    fn special_alias_mro_entries(args) -> Result<Value> { special_aliases::special_mro_entries(_interp, args) }

    #[py_name = "_SpecialGenericAlias.__instancecheck__"]
    fn special_alias_instancecheck(args) -> Result<Value> { special_aliases::special_instancecheck(_interp, args) }

    #[py_name = "_SpecialGenericAlias.__subclasscheck__"]
    fn special_alias_subclasscheck(args) -> Result<Value> { special_aliases::special_subclasscheck(_interp, args) }

    #[py_name = "_DeprecatedGenericAlias.__instancecheck__"]
    fn deprecated_alias_instancecheck(args) -> Result<Value> { special_aliases::deprecated_instancecheck(_interp, args) }

    // ── Class-slot `__class_getitem__` helpers ───────────────────────────────
    //
    // Undotted names keep pyrust's subscript handler from treating them as a
    // `types.GenericAlias` sentinel; `#[method_descriptor]` records that they
    // bind their receiver class (#2960).  `post_load_init` removes them from
    // the module namespace.

    #[method_descriptor]
    #[py_name = "_generic_cgi"]
    fn generic_class_getitem(args) -> Result<Value> {
        let generic = Value::py_class(generation::current_generic_class());
        let (origin, subscript) = receiver_and_subscript(args, generic);
        aliases::make_generic_alias(_interp, origin, subscript)
    }

    #[method_descriptor]
    #[py_name = "_protocol_cgi"]
    fn protocol_class_getitem(args) -> Result<Value> {
        let protocol = Value::py_class(generation::current_protocol_class());
        let (origin, subscript) = receiver_and_subscript(args, protocol);
        aliases::make_generic_alias(_interp, origin, subscript)
    }

    #[method_descriptor]
    #[py_name = "_optional_cgi"]
    fn optional_class_getitem(args) -> Result<Value> { aliases::special_form_class_getitem(_interp, "Optional", args) }

    /// `_SpecialForm.__call__` for the special forms PyRust models as
    /// classes: `typing.Union()` raises "Cannot instantiate typing.Union".
    #[py_name = "_SpecialFormClass.__new__"]
    fn special_form_class_new(args) -> Result<Value> { aliases::special_form_class_new(_interp, args) }

    #[method_descriptor]
    #[py_name = "_union_cgi"]
    fn union_class_getitem(args) -> Result<Value> { aliases::special_form_class_getitem(_interp, "Union", args) }

    #[method_descriptor]
    #[py_name = "_callable_cgi"]
    fn callable_class_getitem(args) -> Result<Value> { aliases::special_form_class_getitem(_interp, "Callable", args) }

    #[method_descriptor]
    #[py_name = "_classvar_cgi"]
    fn classvar_class_getitem(args) -> Result<Value> { aliases::special_form_class_getitem(_interp, "ClassVar", args) }

    #[method_descriptor]
    #[py_name = "_final_cgi"]
    fn final_class_getitem(args) -> Result<Value> { aliases::special_form_class_getitem(_interp, "Final", args) }

    #[method_descriptor]
    #[py_name = "_literal_cgi"]
    fn literal_class_getitem(args) -> Result<Value> { aliases::special_form_class_getitem(_interp, "Literal", args) }

    #[method_descriptor]
    #[py_name = "_type_cgi"]
    fn type_class_getitem(args) -> Result<Value> { aliases::special_form_class_getitem(_interp, "Type", args) }

    #[method_descriptor]
    #[py_name = "_legacy_alias_cgi"]
    fn legacy_alias_class_getitem(args) -> Result<Value> { aliases::legacy_alias_class_getitem(_interp, args) }

    #[method_descriptor]
    #[py_name = "_annotated_cgi"]
    fn annotated_class_getitem(args) -> Result<Value> { forms::annotated_class_getitem(_interp, args) }

    // ── Module functions ─────────────────────────────────────────────────────

    fn cast(args) -> Result<Value> { decorators::cast(_interp, args) }

    fn assert_type(args) -> Result<Value> { decorators::assert_type(_interp, args) }

    fn assert_never(args) -> Result<Value> { decorators::assert_never(_interp, args) }

    fn reveal_type(args) -> Result<Value> { decorators::reveal_type(_interp, args) }

    #[py_name = "final"]
    fn final_decorator(args) -> Result<Value> { decorators::final_(_interp, args) }

    #[py_name = "override"]
    fn override_decorator(args) -> Result<Value> { decorators::override_(_interp, args) }

    fn no_type_check(args) -> Result<Value> { decorators::no_type_check(_interp, args) }

    fn no_type_check_decorator(args) -> Result<Value> { decorators::no_type_check_decorator(_interp, args) }

    fn dataclass_transform(args) -> Result<Value> { decorators::dataclass_transform(_interp, args) }

    fn overload(args) -> Result<Value> { decorators::overload(_interp, args) }

    fn _overload_dummy(args) -> Result<Value> { decorators::overload_dummy(_interp, args) }

    fn get_overloads(args) -> Result<Value> { decorators::get_overloads(_interp, args) }

    fn clear_overloads(args) -> Result<Value> { decorators::clear_overloads(_interp, args) }

    fn is_typeddict(args) -> Result<Value> { decorators::is_typeddict(_interp, args) }

    fn runtime_checkable(args) -> Result<Value> { protocols::runtime_checkable(_interp, args) }

    /// The `__init__` of protocol classes (binds its instance).
    #[method_descriptor]
    #[py_name = "_no_init_or_replace_init"]
    fn no_init_or_replace_init(args) -> Result<Value> { protocols::no_init_or_replace_init(_interp, args) }

    fn get_origin(args) -> Result<Value> { hints::get_origin(_interp, args) }

    fn get_args(args) -> Result<Value> { hints::get_args(_interp, args) }

    fn get_type_hints(args) -> Result<Value> { hints::get_type_hints(_interp, args) }

    fn _type_check(args) -> Result<Value> { special_aliases::type_check_function(_interp, args) }

    fn _type_repr(args) -> Result<Value> { special_aliases::type_repr_function(_interp, args) }

    fn _tp_cache(args) -> Result<Value> { decorators::tp_cache(_interp, args) }

    // The runtime's `NamedTuple` / `TypedDict` adapter entry points.

    fn _namedtuple_functional(args) -> Result<Value> { structural::namedtuple_functional(_interp, args) }

    fn _build_namedtuple_class(args) -> Result<Value> { structural::build_namedtuple_class(_interp, args) }

    fn _typeddict_functional(args) -> Result<Value> { structural::typeddict_functional(_interp, args) }

    fn _build_typeddict_class(args) -> Result<Value> { structural::build_typeddict_class(_interp, args) }

    fn _newtype_dummy_init_subclass(args) -> Result<Value> { new_type::dummy_init_subclass(_interp, args) }

    // ── TypeVar ──────────────────────────────────────────────────────────────
    //
    // CPython signature: TypeVar(name, *constraints, bound=None,
    //                            covariant=False, contravariant=False,
    //                            infer_variance=False)
    // The class only owns the `typing.TypeVar.__init__` registry body; the
    // Python-visible class is the runtime's canonical singleton.

    class TypeVar {
        fn __init__(args) -> Result<Value> { aliases::typevar_init(_interp, args) }

        fn __repr__(args) -> Result<Value> { aliases::typevar_repr(_interp, args) }
    }

    // ── _SpecialForm ─────────────────────────────────────────────────────────

    class _Final {
        #[classmethod]
        fn __init_subclass__(args) -> Result<Value> { forms::final_init_subclass(args) }
    }

    class _SpecialForm {
        fn __init__(args) -> Result<Value> { forms::special_form_init(_interp, args) }
        fn __getattr__(args) -> Result<Value> { forms::special_form_getattr(_interp, args) }
        fn __mro_entries__(args) -> Result<Value> { forms::special_form_mro_entries(_interp, args) }
        fn __repr__(args) -> Result<Value> { forms::special_form_repr(_interp, args) }
        fn __reduce__(args) -> Result<Value> { forms::special_form_reduce(_interp, args) }
        fn __call__(args) -> Result<Value> { forms::special_form_call(_interp, args) }
        fn __or__(args) -> Result<Value> { forms::special_form_or(_interp, args) }
        fn __ror__(args) -> Result<Value> { forms::special_form_ror(_interp, args) }
        fn __instancecheck__(args) -> Result<Value> { forms::special_form_instancecheck(_interp, args) }
        fn __subclasscheck__(args) -> Result<Value> { forms::special_form_subclasscheck(_interp, args) }
        fn __getitem__(args) -> Result<Value> { forms::special_form_getitem(_interp, args) }
    }

    // ── ForwardRef ───────────────────────────────────────────────────────────

    class ForwardRef {
        fn __init__(args) -> Result<Value> { forward_ref::init(_interp, args) }
        fn _evaluate(args) -> Result<Value> { forward_ref::evaluate_method(_interp, args) }
        fn __eq__(args) -> Result<Value> { forward_ref::eq(_interp, args) }
        fn __hash__(args) -> Result<Value> { forward_ref::hash(_interp, args) }
        fn __or__(args) -> Result<Value> { union_operand(_interp, args, false) }
        fn __ror__(args) -> Result<Value> { union_operand(_interp, args, true) }
        fn __repr__(args) -> Result<Value> { forward_ref::repr(_interp, args) }
    }

    // ── NewType ──────────────────────────────────────────────────────────────

    class NewType {
        fn __init__(args) -> Result<Value> { new_type::init(_interp, args) }
        fn __call__(args) -> Result<Value> { new_type::call(_interp, args) }
        fn __mro_entries__(args) -> Result<Value> { new_type::mro_entries(_interp, args) }
        fn __repr__(args) -> Result<Value> { new_type::repr(_interp, args) }
        fn __reduce__(args) -> Result<Value> { new_type::reduce(_interp, args) }
        fn __or__(args) -> Result<Value> { union_operand(_interp, args, false) }
        fn __ror__(args) -> Result<Value> { union_operand(_interp, args, true) }
    }

    // ── Annotated ────────────────────────────────────────────────────────────

    class Annotated {
        fn __new__(args) -> Result<Value> { forms::annotated_new(_interp, args) }

        #[classmethod]
        fn __init_subclass__(args) -> Result<Value> { forms::annotated_init_subclass(_interp, args) }
    }

    class _AnnotatedAlias {
        fn __repr__(args) -> Result<Value> { forms::annotated_alias_repr(_interp, args) }
        fn __reduce__(args) -> Result<Value> { forms::annotated_alias_reduce(_interp, args) }
        fn __eq__(args) -> Result<Value> { forms::annotated_alias_eq(_interp, args) }
        fn __hash__(args) -> Result<Value> { forms::annotated_alias_hash(_interp, args) }
        fn __getattr__(args) -> Result<Value> { forms::annotated_alias_getattr(_interp, args) }
        fn __mro_entries__(args) -> Result<Value> { forms::annotated_alias_mro_entries(_interp, args) }
    }

    class _UnpackGenericAlias {
        fn __repr__(args) -> Result<Value> { forms::unpack_repr(_interp, args) }
        fn __getitem__(args) -> Result<Value> { forms::unpack_getitem(_interp, args) }

        #[getter]
        fn __typing_unpacked_tuple_args__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(forms::unpacked_tuple_args(self_val.0))
        }

        #[getter]
        fn __typing_is_unpacked_typevartuple__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(forms::is_unpacked_typevartuple(self_val.0))
        }
    }

    // ── _UnionGenericAlias ───────────────────────────────────────────────────
    //
    // `type(Union[int, str])`.  Union aliases are native `GenericAlias`
    // values, so these bodies take that receiver rather than a `PyInstance`;
    // `post_load_init` makes the class a `_GenericAlias` subclass and
    // registers it as the type the runtime reports for union aliases.

    class _UnionGenericAlias {
        fn copy_with(args) -> Result<Value> { special_aliases::union_alias_copy_with(_interp, args) }
        fn __getitem__(args) -> Result<Value> { special_aliases::union_alias_getitem(_interp, args) }
        fn __eq__(args) -> Result<Value> { special_aliases::union_alias_eq(_interp, args) }
        fn __hash__(args) -> Result<Value> { special_aliases::union_alias_hash(_interp, args) }
        fn __repr__(args) -> Result<Value> { special_aliases::union_alias_repr(_interp, args) }
        fn __reduce__(args) -> Result<Value> { special_aliases::union_alias_reduce(_interp, args) }
        fn __or__(args) -> Result<Value> { special_aliases::union_alias_or(_interp, args, false) }
        fn __ror__(args) -> Result<Value> { special_aliases::union_alias_or(_interp, args, true) }
        fn __mro_entries__(args) -> Result<Value> { special_aliases::union_alias_mro_entries(_interp, args) }
        fn __instancecheck__(args) -> Result<Value> { special_aliases::union_alias_check(_interp, args, true) }
        fn __subclasscheck__(args) -> Result<Value> { special_aliases::union_alias_check(_interp, args, false) }
    }

    class _ConcatenateGenericAlias {
        constants {
            "__doc__" => Value::none(),
        }
    }

    // ── TypedDict ────────────────────────────────────────────────────────────

    class _TypedDictMeta {
        fn __new__(args) -> Result<Value> { structural::typeddict_meta_new(_interp, args) }
        fn __call__(args) -> Result<Value> { structural::typeddict_meta_call(_interp, args) }
        fn __subclasscheck__(args) -> Result<Value> { structural::typeddict_meta_check(_interp, args) }
        fn __instancecheck__(args) -> Result<Value> { structural::typeddict_meta_check(_interp, args) }
    }

    // ── Hidden function-like helpers (removed from the namespace) ────────────

    class _AbstractMethod {
        constants {
            "__isabstractmethod__" => Value::bool_(true),
        }

        fn __call__(args) -> Result<Value> {
            let _ = (_interp, args);
            Ok(Value::none())
        }

        fn __repr__(args) -> Result<Value> { protocols::abstract_method_repr(_interp, args) }
    }

    class _NoTypeCheckDecorated {
        fn __call__(args) -> Result<Value> { decorators::no_type_check_decorated_call(_interp, args) }
        fn __repr__(args) -> Result<Value> { decorators::function_like_repr(_interp, args) }
    }

    class _TpCacheWrapped {
        fn __call__(args) -> Result<Value> { decorators::tp_cache_call(_interp, args) }
        fn __get__(args) -> Result<Value> { decorators::tp_cache_get(_interp, args) }
        fn __repr__(args) -> Result<Value> { decorators::function_like_repr(_interp, args) }
    }

    class _DataclassTransformDecorator {
        fn __call__(args) -> Result<Value> { decorators::dataclass_transform_call(_interp, args) }
        fn __repr__(args) -> Result<Value> { decorators::function_like_repr(_interp, args) }
    }
}

// ── helpers ───────────────────────────────────────────────────────────────────

fn expect_self(args: &[ExpandedCallArg], fn_name: &str) -> Result<Rc<RefCell<PyInstance>>> {
    match args.first().map(|a| a.value.kind()) {
        Some(ValueKind::PyInstance(rc)) => Ok(Rc::clone(rc)),
        _ => Err(PyError::runtime(format!(
            "internal: {fn_name}() self must be a PyInstance",
        ))),
    }
}

/// The receiver class and subscript of a `__class_getitem__` slot: the
/// subscript form passes `[Cls, item]`, a direct call only `[item]`.
fn receiver_and_subscript(args: &[ExpandedCallArg], fallback: Value) -> (Value, Value) {
    let positionals: Vec<&ExpandedCallArg> = args.iter().filter(|a| a.name.is_none()).collect();
    if positionals.len() >= 2 {
        (
            positionals[0].value.clone(),
            positionals[positionals.len() - 1].value.clone(),
        )
    } else {
        let subscript = positionals
            .first()
            .map(|a| a.value.clone())
            .unwrap_or_else(Value::none);
        (fallback, subscript)
    }
}

/// `__or__` / `__ror__` = `Union[self, other]` / `Union[other, self]`.
fn union_operand(
    interp: &mut crate::interpreter::Interpreter,
    args: &[ExpandedCallArg],
    reflected: bool,
) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let other = args
        .get(1)
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    special_aliases::union_with(interp, this, other, reflected)
}

#[cfg(test)]
mod ownership_tests {
    const OWNER: &str = include_str!("typing.rs");
    const GENERATION: &str = include_str!("typing/generation.rs");
    const ALIASES: &str = include_str!("typing/aliases.rs");
    const SPECIAL_ALIASES: &str = include_str!("typing/special_aliases.rs");
    const IMPLEMENTATIONS: &str = concat!(
        include_str!("typing/aliases.rs"),
        include_str!("typing/args.rs"),
        include_str!("typing/decorators.rs"),
        include_str!("typing/docs.rs"),
        include_str!("typing/forms.rs"),
        include_str!("typing/forward_ref.rs"),
        include_str!("typing/generation.rs"),
        include_str!("typing/hints.rs"),
        include_str!("typing/members.rs"),
        include_str!("typing/new_type.rs"),
        include_str!("typing/protocols.rs"),
        include_str!("typing/special_aliases.rs"),
        include_str!("typing/structural.rs"),
        include_str!("typing/support.rs"),
    );

    #[test]
    fn facade_keeps_the_only_registration_surface() {
        let registration_macro = concat!("pyrust_", "module!");
        assert_eq!(
            OWNER.matches(registration_macro).count(),
            1,
            "typing.rs must remain the only registration owner"
        );
        assert!(
            !IMPLEMENTATIONS.contains(registration_macro),
            "private implementation modules must not register Python names"
        );
    }

    #[test]
    fn implementation_dependencies_are_explicit() {
        let wildcard_parent_import = concat!("use super::", "*");
        assert!(!IMPLEMENTATIONS.contains(wildcard_parent_import));
        assert!(!IMPLEMENTATIONS.contains(concat!("include", "!(")));
    }

    #[test]
    fn no_python_source_is_injected() {
        for forbidden in [
            concat!("include", "_str!"),
            concat!("exec", "_source"),
            concat!("typing", "_py"),
        ] {
            assert!(
                !IMPLEMENTATIONS.contains(forbidden),
                "typing must stay 100% native: found {forbidden}"
            );
        }
    }

    #[test]
    fn responsibilities_stay_owned_by_one_module() {
        assert!(GENERATION.contains("struct TypingGeneration"));
        assert!(GENERATION.contains("STABLE_GENERIC_CLASS"));
        assert!(!GENERATION.contains("Interpreter"));

        assert!(ALIASES.contains("fn build_union"));
        assert!(ALIASES.contains("fn build_legacy_alias_class"));

        assert!(SPECIAL_ALIASES.contains("fn special_getitem"));
        assert!(SPECIAL_ALIASES.contains("fn base_mro_entries"));
        assert!(!SPECIAL_ALIASES.contains("TypingGeneration"));
    }

    #[test]
    fn registration_facade_stays_small() {
        assert!(
            OWNER.lines().count() <= 720,
            "typing registration facade grew beyond its 720-line budget"
        );
    }
}
