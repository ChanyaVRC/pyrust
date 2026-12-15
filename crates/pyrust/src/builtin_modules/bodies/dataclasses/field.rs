//! `Field`, `field()`, `InitVar`, `_FIELD_BASE`, `_DataclassParams` and the
//! sentinel classes of CPython 3.12.3's `Lib/dataclasses.py`.

use std::cell::RefCell;

use smallvec::SmallVec;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::args::{self, bind};
use super::support::{
    call, call_builtin, format_of, generation, getattr_opt, repr_of, set_attr, truthy, type_of,
    types_attr,
};

/// The names `Field.__init__` assigns, in its order.
pub(super) const FIELD_SLOTS: [&str; 11] = [
    "name",
    "type",
    "default",
    "default_factory",
    "repr",
    "hash",
    "init",
    "compare",
    "metadata",
    "kw_only",
    "_field_type",
];

/// `_DataclassParams.__slots__`.
pub(super) const PARAMS_SLOTS: [&str; 10] = [
    "init",
    "repr",
    "eq",
    "order",
    "unsafe_hash",
    "frozen",
    "match_args",
    "kw_only",
    "slots",
    "weakref_slot",
];

// ---------------------------------------------------------------------------
// Sentinels
// ---------------------------------------------------------------------------

/// `_HAS_DEFAULT_FACTORY_CLASS.__repr__`.
pub(super) fn has_default_factory_repr(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&args::HAS_DEFAULT_FACTORY_REPR, args)?;
    Ok(Value::string("<factory>"))
}

/// `_FIELD_BASE.__init__(self, name)`.
pub(super) fn field_base_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FIELD_BASE_INIT, args)?;
    let this = bound.or_none(0);
    set_attr(interp, &this, "name", bound.or_none(1))?;
    Ok(Value::none())
}

/// `_FIELD_BASE.__repr__(self)`: `self.name`.
pub(super) fn field_base_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FIELD_BASE_REPR, args)?;
    let this = bound.or_none(0);
    interp.get_attr(&this, "name")
}

// ---------------------------------------------------------------------------
// Recursive repr guard
// ---------------------------------------------------------------------------

/// One active `__repr__` call: `(wrapper, id(self), _thread.get_ident())`.
type ReprKey = (usize, i64, i64);

// Per-interpreter state (`gil_local!`):
// (a) Why: CPython's `_recursive_repr` keeps a `repr_running` set of
//     `(id(self), _thread.get_ident())` per wrapped `__repr__`, so a
//     recursive call for the same object on the same thread returns '...'.
// (b) Each interpreter (GIL context) has its own stack; keys carry the wrapper
//     identity (one set per wrapper, as in CPython) and the OS thread ident.
//     An entry lives only while its `__repr__` call runs. Nesting depth is
//     0..=2 in almost all calls, so an inline `SmallVec` linear scan avoids
//     SipHash and heap allocation (#4159).
pyrust_core::gil_local! {
    static REPR_RUNNING: RefCell<SmallVec<[ReprKey; 8]>> = RefCell::new(SmallVec::new());
}

/// Run `body` under CPython's `_recursive_repr` guard for `wrapper` (any
/// stable identity of the wrapped `__repr__`): `'...'` for a recursive call.
pub(super) fn recursive_repr(
    interp: &mut Interpreter,
    wrapper: usize,
    this: &Value,
    body: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    let key = (
        wrapper,
        super::support::id_of(this),
        crate::interpreter::current_os_thread_ident(),
    );
    let inserted = REPR_RUNNING.with(|running| {
        let mut stack = running.borrow_mut();
        if stack.contains(&key) {
            false
        } else {
            stack.push(key);
            true
        }
    });
    if !inserted {
        return Ok(Value::string("..."));
    }
    let result = body(interp);
    REPR_RUNNING.with(|running| {
        let mut stack = running.borrow_mut();
        if stack.last() == Some(&key) {
            stack.pop();
        } else if let Some(pos) = stack.iter().rposition(|k| *k == key) {
            stack.swap_remove(pos);
        }
    });
    result
}

/// The identity `Field.__repr__`'s `_recursive_repr` wrapper uses.
const FIELD_REPR_KEY: usize = 1;

// ---------------------------------------------------------------------------
// Field
// ---------------------------------------------------------------------------

/// `Field.__init__(self, default, default_factory, init, repr, hash, compare,
/// metadata, kw_only)`.
pub(super) fn field_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FIELD_INIT, args)?;
    let this = bound.or_none(0);
    let default = bound.or_none(1);
    let default_factory = bound.or_none(2);
    let init = bound.or_none(3);
    let repr = bound.or_none(4);
    let hash = bound.or_none(5);
    let compare = bound.or_none(6);
    let metadata = bound.or_none(7);
    let kw_only = bound.or_none(8);
    set_attr(interp, &this, "name", Value::none())?;
    set_attr(interp, &this, "type", Value::none())?;
    set_attr(interp, &this, "default", default)?;
    set_attr(interp, &this, "default_factory", default_factory)?;
    set_attr(interp, &this, "init", init)?;
    set_attr(interp, &this, "repr", repr)?;
    set_attr(interp, &this, "hash", hash)?;
    set_attr(interp, &this, "compare", compare)?;
    let metadata = if metadata.is_none() {
        generation()?.empty_metadata.clone()
    } else {
        let proxy = types_attr(interp, "MappingProxyType")?;
        call(interp, proxy, &[metadata])?
    };
    set_attr(interp, &this, "metadata", metadata)?;
    set_attr(interp, &this, "kw_only", kw_only)?;
    set_attr(interp, &this, "_field_type", Value::none())?;
    Ok(Value::none())
}

/// `Field.__repr__(self)` (under `_recursive_repr`).
pub(super) fn field_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FIELD_REPR, args)?;
    let this = bound.or_none(0);
    recursive_repr(interp, FIELD_REPR_KEY, &this.clone(), |interp| {
        let mut text = String::from("Field(");
        for (i, name) in [
            "name",
            "type",
            "default",
            "default_factory",
            "init",
            "repr",
            "hash",
            "compare",
            "metadata",
            "kw_only",
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                text.push(',');
            }
            let value = interp.get_attr(&this, name)?;
            text.push_str(name);
            text.push('=');
            text.push_str(&repr_of(interp, &value)?);
        }
        let field_type = interp.get_attr(&this, "_field_type")?;
        text.push_str(",_field_type=");
        text.push_str(&format_of(interp, &field_type)?);
        text.push(')');
        Ok(Value::string(text))
    })
}

/// `Field.__set_name__(self, owner, name)`: forward PEP 487's hook to a
/// descriptor default.
pub(super) fn field_set_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FIELD_SET_NAME, args)?;
    let this = bound.or_none(0);
    let owner = bound.or_none(1);
    let name = bound.or_none(2);
    let default = interp.get_attr(&this, "default")?;
    let default_type = type_of(&default);
    if let Some(func) = getattr_opt(interp, &default_type, "__set_name__")?
        && truthy(interp, &func)?
    {
        call(interp, func, &[default, owner, name])?;
    }
    Ok(Value::none())
}

/// `classmethod(GenericAlias)`: `cls[item]`.
pub(super) fn generic_alias(interp: &mut Interpreter, cls: Value, item: Value) -> Result<Value> {
    let alias = types_attr(interp, "GenericAlias")?;
    call(interp, alias, &[cls, item])
}

/// `field(*, default=MISSING, default_factory=MISSING, init=True, repr=True,
/// hash=None, compare=True, metadata=None, kw_only=MISSING)`.
pub(super) fn field(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FIELD, args)?;
    let generation = generation()?;
    let missing = generation.missing.clone();
    let default = bound.or(0, || missing.clone());
    let default_factory = bound.or(1, || missing.clone());
    let init = bound.or(2, || Value::bool_(true));
    let repr = bound.or(3, || Value::bool_(true));
    let hash = bound.or_none(4);
    let compare = bound.or(5, || Value::bool_(true));
    let metadata = bound.or_none(6);
    let kw_only = bound.or(7, || missing.clone());
    if !generation.is_missing(&default) && !generation.is_missing(&default_factory) {
        return Err(super::support::value_error(
            "cannot specify both default and default_factory",
        ));
    }
    new_field(
        interp,
        &[
            default,
            default_factory,
            init,
            repr,
            hash,
            compare,
            metadata,
            kw_only,
        ],
    )
}

/// `Field(default, default_factory, init, repr, hash, compare, metadata,
/// kw_only)`.
pub(super) fn new_field(interp: &mut Interpreter, values: &[Value]) -> Result<Value> {
    let class = Value::py_class(generation()?.field_class.clone());
    call(interp, class, values)
}

/// `field(default=default)`.
pub(super) fn field_with_default(interp: &mut Interpreter, default: Value) -> Result<Value> {
    let missing = generation()?.missing.clone();
    new_field(
        interp,
        &[
            default,
            missing.clone(),
            Value::bool_(true),
            Value::bool_(true),
            Value::none(),
            Value::bool_(true),
            Value::none(),
            missing,
        ],
    )
}

// ---------------------------------------------------------------------------
// InitVar
// ---------------------------------------------------------------------------

/// `InitVar.__init__(self, type)`.
pub(super) fn initvar_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::INITVAR_INIT, args)?;
    let this = bound.or_none(0);
    set_attr(interp, &this, "type", bound.or_none(1))?;
    Ok(Value::none())
}

/// `InitVar.__repr__(self)`.
pub(super) fn initvar_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::INITVAR_REPR, args)?;
    let this = bound.or_none(0);
    let ty = interp.get_attr(&this, "type")?;
    let is_type = super::support::isinstance_builtin(interp, &ty, "type")?;
    let type_name = if is_type {
        let name = interp.get_attr(&ty, "__name__")?;
        format_of(interp, &name)?
    } else {
        // typing objects, e.g. List[int]
        repr_of(interp, &ty)?
    };
    Ok(Value::string(format!("dataclasses.InitVar[{type_name}]")))
}

/// `InitVar.__class_getitem__(cls, type)`: `InitVar(type)`.
pub(super) fn initvar_class_getitem(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::INITVAR_CLASS_GETITEM, args)?;
    let ty = bound.or_none(1);
    let class = Value::py_class(generation()?.initvar_class.clone());
    call(interp, class, &[ty])
}

// ---------------------------------------------------------------------------
// _DataclassParams
// ---------------------------------------------------------------------------

/// `_DataclassParams.__init__(self, init, repr, eq, order, unsafe_hash,
/// frozen, match_args, kw_only, slots, weakref_slot)`.
pub(super) fn params_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::PARAMS_INIT, args)?;
    let this = bound.or_none(0);
    for (i, name) in PARAMS_SLOTS.iter().enumerate() {
        let value = bound.or_none(i + 1);
        set_attr(interp, &this, name, value)?;
    }
    Ok(Value::none())
}

/// `_DataclassParams.__repr__(self)`.
pub(super) fn params_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::PARAMS_REPR, args)?;
    let this = bound.or_none(0);
    let mut text = String::from("_DataclassParams(");
    for (i, name) in PARAMS_SLOTS.iter().enumerate() {
        if i > 0 {
            text.push(',');
        }
        let value = interp.get_attr(&this, name)?;
        text.push_str(name);
        text.push('=');
        text.push_str(&repr_of(interp, &value)?);
    }
    text.push(')');
    Ok(Value::string(text))
}

/// `_DataclassParams(init, repr, eq, order, unsafe_hash, frozen, match_args,
/// kw_only, slots, weakref_slot)`.
pub(super) fn new_params(interp: &mut Interpreter, values: &[Value]) -> Result<Value> {
    let class = Value::py_class(generation()?.params_class.clone());
    call(interp, class, values)
}

/// `function.__repr__`-style text for the `dataclass(...)` closure.
pub(super) fn decorator_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::DECORATOR_REPR, args)?;
    let this = bound.or_none(0);
    let id = call_builtin(interp, "id", std::slice::from_ref(&this))?;
    let id = id.as_int().unwrap_or_default();
    Ok(Value::string(format!(
        "<function dataclass.<locals>.wrap at {id:#x}>"
    )))
}
