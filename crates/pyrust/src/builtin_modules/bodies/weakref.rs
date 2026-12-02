// `weakref` module — 100% native Rust port of CPython 3.12.3's
// `Lib/weakref.py`, `Lib/_weakrefset.py` and the `_weakref` types of
// `Objects/weakrefobject.c` / `Modules/_weakref.c` (issues #3190, #3663).
//
// - `ref` / `ReferenceType`, `ProxyType`, `CallableProxyType`, `proxy`,
//   `getweakrefcount`, `getweakrefs`, `_remove_dead_weakref`: native weak
//   handles registered in `pyrust_core`'s per-thread weakref registry, which
//   clears them and queues their callbacks the moment the referent dies.
// - `KeyedRef`, `WeakMethod`: the pure-Python `ref` subclasses, their
//   `__slots__` kept in the reference's native state.
// - `WeakSet` (`_weakrefset`), `WeakValueDictionary`, `WeakKeyDictionary`:
//   CPython's algorithms over the same instance attributes (`data`,
//   `_remove`, `_pending_removals`, `_iterating`), with `_IterationGuard`
//   deferring removals while a native generator iterates.
// - `finalize`: class-level registry and flags in `gil_local!` state,
//   registered with `atexit` on first use like CPython.
//
// Deliberate difference: a container generator dropped mid-iteration runs
// its guard's `__exit__` at the next container operation rather than from a
// finaliser (native `Drop` cannot run Python code).
//
// Layout of `bodies/weakref/`: `args` (argument binding), `support`
// (class registry and Python-protocol helpers), `reference` (`ref`,
// `KeyedRef`), `proxy`, `method` (`WeakMethod`), `iteration`
// (`_IterationGuard`, `_remove` callbacks, generators), `weakset`,
// `mappings`, `finalize`, `docs`.
//
// Reference: <https://docs.python.org/3.12/library/weakref.html>

#[path = "weakref/args.rs"]
mod args;
#[path = "weakref/docs.rs"]
mod docs;
#[path = "weakref/finalize.rs"]
mod finalize;
#[path = "weakref/iteration.rs"]
mod iteration;
#[path = "weakref/mappings.rs"]
mod mappings;
#[path = "weakref/method.rs"]
mod method;
#[path = "weakref/proxy.rs"]
mod proxy;
#[path = "weakref/reference.rs"]
mod reference;
#[path = "weakref/support.rs"]
mod support;
#[path = "weakref/weakset.rs"]
mod weakset;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::{BinaryOp, UnaryOp};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

use self::finalize::InfoSlot;
use self::iteration::IterKind;
use self::proxy::{Bin, Unary};

/// `weakref.__all__`.
const ALL: [&str; 13] = [
    "ref",
    "proxy",
    "getweakrefcount",
    "getweakrefs",
    "WeakKeyDictionary",
    "ReferenceType",
    "ProxyType",
    "CallableProxyType",
    "ProxyTypes",
    "WeakValueDictionary",
    "WeakSet",
    "WeakMethod",
    "finalize",
];

/// The docstring of a native `weakref` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Run the `_IterationGuard.__exit__` of weak-container generators dropped
/// mid-iteration (`gc.collect()` calls this, as CPython's collector runs
/// generator finalisers).
pub(crate) fn run_deferred_iteration_exits(interp: &mut Interpreter) {
    iteration::run_deferred_exits(interp);
}

/// The single argument of a `METH_O` function of `_weakref`.
fn meth_o(name: &str, args: &[ExpandedCallArg]) -> Result<Value> {
    args::no_keywords(&format!("_weakref.{name}"), args)?;
    match args {
        [arg] => Ok(arg.value.clone()),
        _ => Err(support::type_error(format!(
            "_weakref.{name}() takes exactly one argument ({} given)",
            args.len()
        ))),
    }
}

fn class_attr(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<support::ClassRc> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("weakref: {name} is not a class"))),
    }
}

fn take_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<support::ClassRc> {
    let class = class_attr(module, name)?;
    module.borrow_mut().attrs.shift_remove(name);
    Ok(class)
}

fn set_class_attrs(class: &support::ClassRc, attrs: &[(&str, Value)]) {
    let mut class = class.borrow_mut();
    for (name, value) in attrs {
        class.attrs.insert((*name).to_string(), value.clone());
    }
    class.bump_mutation_version();
}

/// `("a", "b", ...)`: a class body's `__slots__` tuple.
fn slots_tuple(names: &[&str]) -> Value {
    Value::tuple(names.iter().map(|name| Value::string(*name)).collect())
}

/// Make `class` a C-level type: no `__dict__`, no weak references (unless
/// `weakrefable`), and CPython's dotted `tp_name` in error messages.
fn make_static(class: &support::ClassRc, tp_name: Option<&'static str>, weakrefable: bool) {
    let mut class = class.borrow_mut();
    class.slots = Some(if weakrefable {
        std::iter::once("__weakref__".to_string()).collect()
    } else {
        indexmap::IndexSet::new()
    });
    if let Some(tp_name) = tp_name {
        class.error_name = Some(tp_name);
    }
    class.bump_mutation_version();
}

/// Wire the classes into CPython's shape: hidden helpers, `_collections_abc`
/// bases, `__module__` / `__qualname__` / `__doc__` / `__hash__`, the class
/// aliases (`__iter__ = keys`, `__copy__ = copy`, `__hash__ = ref.__hash__`),
/// `finalize`'s class attributes, and the module namespace.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let reference = class_attr(module, "ReferenceType")?;
    let proxy_cls = class_attr(module, "ProxyType")?;
    let callable_proxy = class_attr(module, "CallableProxyType")?;
    let keyed_ref = class_attr(module, "KeyedRef")?;
    let weak_method = class_attr(module, "WeakMethod")?;
    let guard = class_attr(module, "_IterationGuard")?;
    let weak_set = class_attr(module, "WeakSet")?;
    let value_dict = class_attr(module, "WeakValueDictionary")?;
    let key_dict = class_attr(module, "WeakKeyDictionary")?;
    let finalize_cls = class_attr(module, "finalize")?;
    let remover = take_class(module, "_WeakContainerRemove")?;
    let method_callback = take_class(module, "_WeakMethodCallback")?;
    let info = take_class(module, "_Info")?;

    support::install_classes(support::Classes {
        reference: Rc::clone(&reference),
        proxy: Rc::clone(&proxy_cls),
        callable_proxy: Rc::clone(&callable_proxy),
        keyed_ref: Rc::clone(&keyed_ref),
        weak_method: Rc::clone(&weak_method),
        guard: Rc::clone(&guard),
        remover: Rc::clone(&remover),
        method_callback: Rc::clone(&method_callback),
        weak_set: Rc::clone(&weak_set),
        value_dict: Rc::clone(&value_dict),
        key_dict: Rc::clone(&key_dict),
        finalize: Rc::clone(&finalize_cls),
        info: Rc::clone(&info),
    });

    // The C types of `_weakref`.
    make_static(&reference, Some("weakref.ReferenceType"), false);
    set_class_attrs(&reference, &[("__doc__", Value::none())]);
    for (class, tp_name) in [
        (&proxy_cls, "weakref.ProxyType"),
        (&callable_proxy, "weakref.CallableProxyType"),
    ] {
        make_static(class, Some(tp_name), false);
        class.borrow_mut().non_subclassable_name = Some(tp_name);
        set_class_attrs(
            class,
            &[("__doc__", Value::none()), ("__hash__", Value::none())],
        );
    }

    // `KeyedRef` / `WeakMethod`: `__slots__` subclasses of `ref`.
    make_static(&keyed_ref, None, false);
    set_class_attrs(
        &keyed_ref,
        &[
            ("__doc__", Value::string(docs::KEYED_REF_DOC)),
            ("__slots__", slots_tuple(&["key"])),
        ],
    );
    make_static(&weak_method, None, true);
    let ref_hash = reference
        .borrow()
        .attrs
        .get("__hash__")
        .cloned()
        .unwrap_or_else(Value::none);
    set_class_attrs(
        &weak_method,
        &[
            ("__doc__", Value::string(docs::WEAK_METHOD_DOC)),
            (
                "__slots__",
                slots_tuple(&["_func_ref", "_meth_type", "_alive", "__weakref__"]),
            ),
            ("__hash__", ref_hash),
        ],
    );

    // Hidden helpers: the `_remove` / `_cb` closures.
    for class in [&remover, &method_callback] {
        make_static(class, None, false);
    }

    // `_weakrefset`.
    for class in [&guard, &weak_set] {
        set_class_attrs(
            class,
            &[
                ("__module__", Value::string("_weakrefset")),
                ("__doc__", Value::none()),
            ],
        );
    }
    set_class_attrs(&weak_set, &[("__hash__", Value::none())]);
    crate::builtin_modules::collections_abc::register_virtual_mutable_set(interp, &weak_set)?;

    // The mappings derive from `_collections_abc.MutableMapping`.
    let abc_module = interp.load_module("_collections_abc")?;
    let mutable_mapping = interp.get_attr(&abc_module, "MutableMapping")?;
    let ValueKind::PyClass(mutable_mapping) = mutable_mapping.kind() else {
        return Err(PyError::runtime(
            "weakref: MutableMapping is not a class".into(),
        ));
    };
    let mutable_mapping = Rc::clone(mutable_mapping);
    let abc = interp.load_module("abc")?;
    let abc_meta = interp.get_attr(&abc, "ABCMeta")?;
    let ValueKind::PyClass(abc_meta) = abc_meta.kind() else {
        return Err(PyError::runtime("weakref: ABCMeta is not a class".into()));
    };
    let abc_meta = Rc::clone(abc_meta);
    for (class, doc) in [
        (&value_dict, docs::WEAK_VALUE_DICTIONARY_DOC),
        (&key_dict, docs::WEAK_KEY_DICTIONARY_DOC),
    ] {
        crate::builtin_modules::macros::link_class_bases(class, vec![Rc::clone(&mutable_mapping)]);
        let aliases = {
            let c = class.borrow();
            (c.attrs.get("copy").cloned(), c.attrs.get("keys").cloned())
        };
        let mut c = class.borrow_mut();
        c.metatype = Some(Rc::clone(&abc_meta));
        c.attrs.insert("__doc__".to_string(), Value::string(doc));
        if let Some(copy) = aliases.0 {
            c.attrs.insert("__copy__".to_string(), copy);
        }
        if let Some(keys) = aliases.1 {
            c.attrs.insert("__iter__".to_string(), keys);
        }
        c.attrs.insert(
            "__abstractmethods__".to_string(),
            pyrust_builtins::frozenset::frozenset(crate::value::PySet::default()),
        );
        c.attrs.insert(
            "_abc_impl".to_string(),
            crate::builtin_modules::abc::new_abc_impl(),
        );
        c.bump_mutation_version();
    }

    // `finalize` and `finalize._Info`.
    let (registry, index_iter) = finalize::install(interp)?;
    make_static(&finalize_cls, None, false);
    make_static(&info, None, false);
    {
        let mut c = info.borrow_mut();
        c.qualname = "finalize._Info".to_string();
        c.attrs.insert(
            "__slots__".to_string(),
            slots_tuple(&["weakref", "func", "args", "kwargs", "atexit", "index"]),
        );
        c.attrs.insert("__doc__".to_string(), Value::none());
        c.bump_mutation_version();
    }
    set_class_attrs(
        &finalize_cls,
        &[
            ("__doc__", Value::string(docs::FINALIZE_DOC)),
            ("__slots__", slots_tuple(&[])),
            ("_registry", registry),
            ("_shutdown", Value::bool_(false)),
            ("_index_iter", index_iter),
            ("_dirty", Value::bool_(false)),
            ("_registered_with_atexit", Value::bool_(false)),
            ("_Info", Value::py_class(Rc::clone(&info))),
        ],
    );

    // The module namespace.
    let sys = interp.load_module("sys")?;
    let itertools = interp.load_module("itertools")?;
    let mut m = module.borrow_mut();
    m.attrs
        .insert("__doc__".to_string(), Value::string(docs::MODULE_DOC));
    m.attrs
        .insert("ref".to_string(), Value::py_class(Rc::clone(&reference)));
    m.attrs.insert(
        "ProxyTypes".to_string(),
        Value::tuple(vec![
            Value::py_class(Rc::clone(&proxy_cls)),
            Value::py_class(Rc::clone(&callable_proxy)),
        ]),
    );
    m.attrs.insert(
        "__all__".to_string(),
        Value::list(ALL.iter().map(|name| Value::string(*name)).collect()),
    );
    m.attrs.insert("_collections_abc".to_string(), abc_module);
    m.attrs.insert("sys".to_string(), sys);
    m.attrs.insert("itertools".to_string(), itertools);
    Ok(())
}

pyrust_module! {
    /// `weakref.getweakrefcount(object, /)`.
    fn getweakrefcount(args) -> Result<Value> {
        let obj = meth_o("getweakrefcount", args)?;
        if pyrust_core::has_pending_weakref_callbacks() {
            _interp.drain_pending_weakref_callbacks();
        }
        let Some(addr) = pyrust_core::weakref_target_addr(&obj) else {
            return Ok(Value::int(0));
        };
        Ok(Value::int(pyrust_core::get_weakref_count(addr) as i64))
    }

    /// `weakref.getweakrefs(object, /)`.
    fn getweakrefs(args) -> Result<Value> {
        let obj = meth_o("getweakrefs", args)?;
        if pyrust_core::has_pending_weakref_callbacks() {
            _interp.drain_pending_weakref_callbacks();
        }
        let Some(addr) = pyrust_core::weakref_target_addr(&obj) else {
            return Ok(Value::list(Vec::new()));
        };
        Ok(Value::list(pyrust_core::get_weakrefs(addr)))
    }

    /// `weakref.proxy(object, callback=None, /)`.
    fn proxy(args) -> Result<Value> {
        proxy::proxy(_interp, args)
    }

    /// `_weakref._remove_dead_weakref(dct, key, /)`.
    fn _remove_dead_weakref(args) -> Result<Value> {
        iteration::remove_dead_weakref_fn(_interp, args)
    }

    class ReferenceType {
        fn __new__(args) -> Result<Value> {
            reference::ref_new(_interp, args)
        }

        fn __init__(args) -> Result<Value> {
            reference::ref_init(args)
        }

        fn __call__(args) -> Result<Value> {
            reference::ref_call(args)
        }

        fn __hash__(args) -> Result<Value> {
            reference::ref_hash(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            reference::ref_repr(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            reference::ref_richcompare(_interp, args, BinaryOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            reference::ref_richcompare(_interp, args, BinaryOp::Ne)
        }

        fn __lt__(args) -> Result<Value> {
            reference::ref_richcompare(_interp, args, BinaryOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            reference::ref_richcompare(_interp, args, BinaryOp::Le)
        }

        fn __gt__(args) -> Result<Value> {
            reference::ref_richcompare(_interp, args, BinaryOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            reference::ref_richcompare(_interp, args, BinaryOp::Ge)
        }

        #[getter("__callback__")]
        fn __callback__(args) -> Result<Value> {
            reference::ref_callback(args)
        }

        #[classmethod]
        fn __class_getitem__(
            #[positional_only] cls: PyValueRef<'_>,
            #[positional_only] item: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            Ok(support::generic_alias(cls.0, item.0))
        }
    }

    class ProxyType {
        fn __new__(args) -> Result<Value> {
            proxy::proxy_new(args, "weakref.ProxyType")
        }
        fn __repr__(args) -> Result<Value> { proxy::repr(args) }
        fn __str__(args) -> Result<Value> { proxy::str(_interp, args) }
        fn __getattribute__(args) -> Result<Value> { proxy::getattribute(_interp, args) }
        fn __setattr__(args) -> Result<Value> { proxy::setattr(_interp, args) }
        fn __delattr__(args) -> Result<Value> { proxy::delattr(_interp, args) }
        fn __lt__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Lt) }
        fn __le__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Le) }
        fn __eq__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Eq) }
        fn __ne__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Ne) }
        fn __gt__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Gt) }
        fn __ge__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Ge) }
        fn __iter__(args) -> Result<Value> { proxy::iter(_interp, args) }
        fn __next__(args) -> Result<Value> { proxy::next(_interp, args) }
        fn __add__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Add)) }
        fn __radd__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Add)) }
        fn __sub__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Sub)) }
        fn __rsub__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Sub)) }
        fn __mul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Mul)) }
        fn __rmul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Mul)) }
        fn __mod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Mod)) }
        fn __rmod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Mod)) }
        fn __divmod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Divmod) }
        fn __rdivmod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::RDivmod) }
        fn __pow__(args) -> Result<Value> { proxy::power(_interp, args, 0) }
        fn __rpow__(args) -> Result<Value> { proxy::power(_interp, args, 1) }
        fn __neg__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Op(UnaryOp::Neg)) }
        fn __pos__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Op(UnaryOp::Pos)) }
        fn __abs__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Abs) }
        fn __bool__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Bool) }
        fn __invert__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Op(UnaryOp::BitNot)) }
        fn __lshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::LShift)) }
        fn __rlshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::LShift)) }
        fn __rshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::RShift)) }
        fn __rrshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::RShift)) }
        fn __and__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::BitAnd)) }
        fn __rand__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::BitAnd)) }
        fn __xor__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::BitXor)) }
        fn __rxor__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::BitXor)) }
        fn __or__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::BitOr)) }
        fn __ror__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::BitOr)) }
        fn __int__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Int) }
        fn __float__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Float) }
        fn __iadd__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Add)) }
        fn __isub__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Sub)) }
        fn __imul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Mul)) }
        fn __imod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Mod)) }
        fn __ipow__(args) -> Result<Value> { proxy::power(_interp, args, 2) }
        fn __ilshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::LShift)) }
        fn __irshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::RShift)) }
        fn __iand__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::BitAnd)) }
        fn __ixor__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::BitXor)) }
        fn __ior__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::BitOr)) }
        fn __floordiv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::FloorDiv)) }
        fn __rfloordiv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::FloorDiv)) }
        fn __truediv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Div)) }
        fn __rtruediv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Div)) }
        fn __ifloordiv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::FloorDiv)) }
        fn __itruediv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Div)) }
        fn __index__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Index) }
        fn __matmul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::MatMul)) }
        fn __rmatmul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::MatMul)) }
        fn __imatmul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::MatMul)) }
        fn __len__(args) -> Result<Value> { proxy::length(_interp, args) }
        fn __getitem__(args) -> Result<Value> { proxy::getitem(_interp, args) }
        fn __setitem__(args) -> Result<Value> { proxy::setitem(_interp, args) }
        fn __delitem__(args) -> Result<Value> { proxy::delitem(_interp, args) }
        fn __contains__(args) -> Result<Value> { proxy::contains(_interp, args) }
        fn __bytes__(args) -> Result<Value> { proxy::call_special(_interp, args, "__bytes__") }
        fn __reversed__(args) -> Result<Value> { proxy::call_special(_interp, args, "__reversed__") }
    }

    class CallableProxyType {
        fn __new__(args) -> Result<Value> {
            proxy::proxy_new(args, "weakref.CallableProxyType")
        }
        fn __repr__(args) -> Result<Value> { proxy::repr(args) }
        fn __call__(args) -> Result<Value> { proxy::call_target(_interp, args) }
        fn __str__(args) -> Result<Value> { proxy::str(_interp, args) }
        fn __getattribute__(args) -> Result<Value> { proxy::getattribute(_interp, args) }
        fn __setattr__(args) -> Result<Value> { proxy::setattr(_interp, args) }
        fn __delattr__(args) -> Result<Value> { proxy::delattr(_interp, args) }
        fn __lt__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Lt) }
        fn __le__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Le) }
        fn __eq__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Eq) }
        fn __ne__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Ne) }
        fn __gt__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Gt) }
        fn __ge__(args) -> Result<Value> { proxy::compare(_interp, args, BinaryOp::Ge) }
        fn __iter__(args) -> Result<Value> { proxy::iter(_interp, args) }
        fn __next__(args) -> Result<Value> { proxy::next(_interp, args) }
        fn __add__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Add)) }
        fn __radd__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Add)) }
        fn __sub__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Sub)) }
        fn __rsub__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Sub)) }
        fn __mul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Mul)) }
        fn __rmul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Mul)) }
        fn __mod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Mod)) }
        fn __rmod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Mod)) }
        fn __divmod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Divmod) }
        fn __rdivmod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::RDivmod) }
        fn __pow__(args) -> Result<Value> { proxy::power(_interp, args, 0) }
        fn __rpow__(args) -> Result<Value> { proxy::power(_interp, args, 1) }
        fn __neg__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Op(UnaryOp::Neg)) }
        fn __pos__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Op(UnaryOp::Pos)) }
        fn __abs__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Abs) }
        fn __bool__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Bool) }
        fn __invert__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Op(UnaryOp::BitNot)) }
        fn __lshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::LShift)) }
        fn __rlshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::LShift)) }
        fn __rshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::RShift)) }
        fn __rrshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::RShift)) }
        fn __and__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::BitAnd)) }
        fn __rand__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::BitAnd)) }
        fn __xor__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::BitXor)) }
        fn __rxor__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::BitXor)) }
        fn __or__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::BitOr)) }
        fn __ror__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::BitOr)) }
        fn __int__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Int) }
        fn __float__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Float) }
        fn __iadd__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Add)) }
        fn __isub__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Sub)) }
        fn __imul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Mul)) }
        fn __imod__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Mod)) }
        fn __ipow__(args) -> Result<Value> { proxy::power(_interp, args, 2) }
        fn __ilshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::LShift)) }
        fn __irshift__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::RShift)) }
        fn __iand__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::BitAnd)) }
        fn __ixor__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::BitXor)) }
        fn __ior__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::BitOr)) }
        fn __floordiv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::FloorDiv)) }
        fn __rfloordiv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::FloorDiv)) }
        fn __truediv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::Div)) }
        fn __rtruediv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::Div)) }
        fn __ifloordiv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::FloorDiv)) }
        fn __itruediv__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::Div)) }
        fn __index__(args) -> Result<Value> { proxy::unary(_interp, args, Unary::Index) }
        fn __matmul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Op(BinaryOp::MatMul)) }
        fn __rmatmul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::Reflected(BinaryOp::MatMul)) }
        fn __imatmul__(args) -> Result<Value> { proxy::binary(_interp, args, Bin::InPlace(BinaryOp::MatMul)) }
        fn __len__(args) -> Result<Value> { proxy::length(_interp, args) }
        fn __getitem__(args) -> Result<Value> { proxy::getitem(_interp, args) }
        fn __setitem__(args) -> Result<Value> { proxy::setitem(_interp, args) }
        fn __delitem__(args) -> Result<Value> { proxy::delitem(_interp, args) }
        fn __contains__(args) -> Result<Value> { proxy::contains(_interp, args) }
    }

    class WeakMethod("ReferenceType") {
        fn __new__(args) -> Result<Value> {
            method::new(_interp, args)
        }

        fn __call__(args) -> Result<Value> {
            method::call_method(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            method::richcompare(_interp, args, BinaryOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            method::richcompare(_interp, args, BinaryOp::Ne)
        }

        #[getter("_alive")]
        fn _alive(args) -> Result<Value> {
            method::get_slot(args, "_alive", |s| s.method_alive.clone())
        }

        #[setter("_alive")]
        fn _set_alive(args) -> Result<Value> {
            method::set_slot(args, "_alive", |s, v| s.method_alive = Some(v))
        }

        #[getter("_func_ref")]
        fn _func_ref(args) -> Result<Value> {
            method::get_slot(args, "_func_ref", |s| s.func_ref.clone())
        }

        #[setter("_func_ref")]
        fn _set_func_ref(args) -> Result<Value> {
            method::set_slot(args, "_func_ref", |s, v| s.func_ref = Some(v))
        }

        #[getter("_meth_type")]
        fn _meth_type(args) -> Result<Value> {
            method::get_slot(args, "_meth_type", |s| s.meth_type.clone())
        }

        #[setter("_meth_type")]
        fn _set_meth_type(args) -> Result<Value> {
            method::set_slot(args, "_meth_type", |s, v| s.meth_type = Some(v))
        }
    }

    class KeyedRef("ReferenceType") {
        fn __new__(args) -> Result<Value> {
            reference::keyed_new(_interp, args)
        }

        fn __init__(args) -> Result<Value> {
            reference::keyed_init(args)
        }

        #[getter("key")]
        fn key(args) -> Result<Value> {
            let (this, _) = args::receiver(args, "key")?;
            reference::keyed_key(this)
        }

        #[setter("key")]
        fn set_key(args) -> Result<Value> {
            let (this, rest) = args::receiver(args, "key")?;
            let value = rest
                .first()
                .map(|a| a.value.clone())
                .ok_or_else(|| support::type_error("can't delete attribute"))?;
            reference::set_keyed_key(this, value)?;
            Ok(Value::none())
        }
    }

    class _IterationGuard {
        fn __init__(args) -> Result<Value> {
            iteration::guard_init(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            iteration::guard_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            iteration::guard_exit(_interp, args)
        }
    }

    class _WeakContainerRemove {
        fn __call__(args) -> Result<Value> {
            iteration::remover_call(_interp, args)
        }
    }

    class _WeakMethodCallback {
        fn __call__(args) -> Result<Value> {
            method::callback_call(_interp, args)
        }
    }

    class WeakSet {
        fn __init__(args) -> Result<Value> { weakset::init(_interp, args) }
        fn _commit_removals(args) -> Result<Value> { weakset::commit_removals(_interp, args) }
        fn __iter__(args) -> Result<Value> { weakset::iterate(args) }
        fn __len__(args) -> Result<Value> { weakset::length(_interp, args) }
        fn __contains__(args) -> Result<Value> { weakset::has(_interp, args) }
        fn __reduce__(args) -> Result<Value> { weakset::reduce(_interp, args) }
        fn add(args) -> Result<Value> { weakset::add(_interp, args) }
        fn clear(args) -> Result<Value> { weakset::clear(_interp, args) }
        fn copy(args) -> Result<Value> { weakset::copy(_interp, args) }
        fn pop(args) -> Result<Value> { weakset::pop(_interp, args) }
        fn remove(args) -> Result<Value> { weakset::remove(_interp, args) }
        fn discard(args) -> Result<Value> { weakset::discard(_interp, args) }
        fn update(args) -> Result<Value> { weakset::update(_interp, args) }
        fn __ior__(args) -> Result<Value> { weakset::ior(_interp, args) }
        fn difference(args) -> Result<Value> { weakset::difference(_interp, args) }
        fn __sub__(args) -> Result<Value> { weakset::difference(_interp, args) }
        fn difference_update(args) -> Result<Value> { weakset::difference_update(_interp, args) }
        fn __isub__(args) -> Result<Value> { weakset::isub(_interp, args) }
        fn intersection(args) -> Result<Value> { weakset::intersection(_interp, args) }
        fn __and__(args) -> Result<Value> { weakset::intersection(_interp, args) }
        fn intersection_update(args) -> Result<Value> { weakset::intersection_update(_interp, args) }
        fn __iand__(args) -> Result<Value> { weakset::iand(_interp, args) }
        fn issubset(args) -> Result<Value> { weakset::issubset(_interp, args) }
        fn __le__(args) -> Result<Value> { weakset::issubset(_interp, args) }
        fn __lt__(args) -> Result<Value> { weakset::strict_compare(_interp, args, BinaryOp::Lt) }
        fn issuperset(args) -> Result<Value> { weakset::issuperset(_interp, args) }
        fn __ge__(args) -> Result<Value> { weakset::issuperset(_interp, args) }
        fn __gt__(args) -> Result<Value> { weakset::strict_compare(_interp, args, BinaryOp::Gt) }
        fn __eq__(args) -> Result<Value> { weakset::eq(_interp, args) }
        fn symmetric_difference(args) -> Result<Value> { weakset::symmetric_difference(_interp, args) }
        fn __xor__(args) -> Result<Value> { weakset::symmetric_difference(_interp, args) }
        fn symmetric_difference_update(args) -> Result<Value> {
            weakset::symmetric_difference_update(_interp, args)
        }
        fn __ixor__(args) -> Result<Value> { weakset::ixor(_interp, args) }
        fn union(args) -> Result<Value> { weakset::union(_interp, args) }
        fn __or__(args) -> Result<Value> { weakset::union(_interp, args) }
        fn isdisjoint(args) -> Result<Value> { weakset::isdisjoint(_interp, args) }
        fn __repr__(args) -> Result<Value> { weakset::represent(_interp, args) }

        #[classmethod]
        fn __class_getitem__(
            #[positional_only] cls: PyValueRef<'_>,
            #[positional_only] item: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            Ok(support::generic_alias(cls.0, item.0))
        }
    }

    class WeakValueDictionary {
        fn __init__(args) -> Result<Value> { mappings::value_init(_interp, args) }
        fn _commit_removals(args) -> Result<Value> { mappings::value_commit_removals(_interp, args) }
        fn __getitem__(args) -> Result<Value> { mappings::value_getitem(_interp, args) }
        fn __delitem__(args) -> Result<Value> { mappings::value_delitem(_interp, args) }
        fn __len__(args) -> Result<Value> { mappings::value_len(_interp, args) }
        fn __contains__(args) -> Result<Value> { mappings::value_contains(_interp, args) }
        fn __repr__(args) -> Result<Value> { mappings::value_repr(_interp, args) }
        fn __setitem__(args) -> Result<Value> { mappings::value_setitem(_interp, args) }
        fn copy(args) -> Result<Value> { mappings::value_copy(_interp, args) }
        fn __deepcopy__(args) -> Result<Value> { mappings::value_deepcopy(_interp, args) }
        fn get(args) -> Result<Value> { mappings::value_get(_interp, args) }
        fn items(args) -> Result<Value> {
            let _ = _interp;
            mappings::value_iter(args, "WeakValueDictionary.items", IterKind::ValueItems)
        }
        fn keys(args) -> Result<Value> {
            let _ = _interp;
            mappings::value_iter(args, "WeakValueDictionary.keys", IterKind::ValueKeys)
        }
        fn itervaluerefs(args) -> Result<Value> {
            let _ = _interp;
            mappings::value_iter(args, "WeakValueDictionary.itervaluerefs", IterKind::ValueRefs)
        }
        fn values(args) -> Result<Value> {
            let _ = _interp;
            mappings::value_iter(args, "WeakValueDictionary.values", IterKind::ValueValues)
        }
        fn popitem(args) -> Result<Value> { mappings::value_popitem(_interp, args) }
        fn pop(args) -> Result<Value> { mappings::value_pop(_interp, args) }
        fn setdefault(args) -> Result<Value> { mappings::value_setdefault(_interp, args) }
        fn update(args) -> Result<Value> { mappings::value_update(_interp, args) }
        fn valuerefs(args) -> Result<Value> { mappings::value_valuerefs(_interp, args) }
        fn __ior__(args) -> Result<Value> { mappings::ior(_interp, args, "WeakValueDictionary.__ior__") }
        fn __or__(args) -> Result<Value> { mappings::or(_interp, args, "WeakValueDictionary.__or__") }
        fn __ror__(args) -> Result<Value> { mappings::ror(_interp, args, "WeakValueDictionary.__ror__") }
    }

    class WeakKeyDictionary {
        fn __init__(args) -> Result<Value> { mappings::key_init(_interp, args) }
        fn _commit_removals(args) -> Result<Value> { mappings::key_commit_removals(_interp, args) }
        fn _scrub_removals(args) -> Result<Value> { mappings::key_scrub_removals(_interp, args) }
        fn __delitem__(args) -> Result<Value> { mappings::key_delitem(_interp, args) }
        fn __getitem__(args) -> Result<Value> { mappings::key_getitem(_interp, args) }
        fn __len__(args) -> Result<Value> { mappings::key_len(_interp, args) }
        fn __repr__(args) -> Result<Value> { mappings::key_repr(_interp, args) }
        fn __setitem__(args) -> Result<Value> { mappings::key_setitem(_interp, args) }
        fn copy(args) -> Result<Value> { mappings::key_copy(_interp, args) }
        fn __deepcopy__(args) -> Result<Value> { mappings::key_deepcopy(_interp, args) }
        fn get(args) -> Result<Value> { mappings::key_get(_interp, args) }
        fn __contains__(args) -> Result<Value> { mappings::key_contains(_interp, args) }
        fn items(args) -> Result<Value> {
            let _ = _interp;
            mappings::key_iter(args, "WeakKeyDictionary.items", IterKind::KeyItems)
        }
        fn keys(args) -> Result<Value> {
            let _ = _interp;
            mappings::key_iter(args, "WeakKeyDictionary.keys", IterKind::KeyKeys)
        }
        fn values(args) -> Result<Value> {
            let _ = _interp;
            mappings::key_iter(args, "WeakKeyDictionary.values", IterKind::KeyValues)
        }
        fn keyrefs(args) -> Result<Value> { mappings::key_keyrefs(_interp, args) }
        fn popitem(args) -> Result<Value> { mappings::key_popitem(_interp, args) }
        fn pop(args) -> Result<Value> { mappings::key_pop(_interp, args) }
        fn setdefault(args) -> Result<Value> { mappings::key_setdefault(_interp, args) }
        fn update(args) -> Result<Value> { mappings::key_update(_interp, args) }
        fn __ior__(args) -> Result<Value> { mappings::ior(_interp, args, "WeakKeyDictionary.__ior__") }
        fn __or__(args) -> Result<Value> { mappings::or(_interp, args, "WeakKeyDictionary.__or__") }
        fn __ror__(args) -> Result<Value> { mappings::ror(_interp, args, "WeakKeyDictionary.__ror__") }
    }

    class finalize {
        fn __init__(args) -> Result<Value> { finalize::init(_interp, args) }
        fn __call__(args) -> Result<Value> { finalize::call_finalizer(_interp, args) }
        fn detach(args) -> Result<Value> { finalize::detach(_interp, args) }
        fn peek(args) -> Result<Value> { finalize::peek(_interp, args) }

        #[getter("alive")]
        fn alive(args) -> Result<Value> {
            finalize::alive(_interp, args)
        }

        #[getter("atexit")]
        fn atexit(args) -> Result<Value> {
            finalize::atexit_get(_interp, args)
        }

        #[setter("atexit")]
        fn set_atexit(args) -> Result<Value> {
            finalize::atexit_set(_interp, args)
        }

        fn __repr__(args) -> Result<Value> { finalize::represent(_interp, args) }

        #[classmethod]
        fn _select_for_exit(args) -> Result<Value> {
            finalize::select_for_exit(_interp, args)
        }

        #[classmethod]
        fn _exitfunc(args) -> Result<Value> {
            finalize::exitfunc(_interp, args)
        }
    }

    class _Info {
        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            finalize::info_new(args)
        }

        #[getter("weakref")]
        fn weakref(args) -> Result<Value> { finalize::info_get(args, InfoSlot::Weakref) }
        #[setter("weakref")]
        fn set_weakref(args) -> Result<Value> { finalize::info_set(args, InfoSlot::Weakref) }
        #[getter("func")]
        fn func(args) -> Result<Value> { finalize::info_get(args, InfoSlot::Func) }
        #[setter("func")]
        fn set_func(args) -> Result<Value> { finalize::info_set(args, InfoSlot::Func) }
        #[getter("args")]
        fn args(args) -> Result<Value> { finalize::info_get(args, InfoSlot::Args) }
        #[setter("args")]
        fn set_args(args) -> Result<Value> { finalize::info_set(args, InfoSlot::Args) }
        #[getter("kwargs")]
        fn kwargs(args) -> Result<Value> { finalize::info_get(args, InfoSlot::Kwargs) }
        #[setter("kwargs")]
        fn set_kwargs(args) -> Result<Value> { finalize::info_set(args, InfoSlot::Kwargs) }
        #[getter("atexit")]
        fn atexit(args) -> Result<Value> { finalize::info_get(args, InfoSlot::Atexit) }
        #[setter("atexit")]
        fn set_atexit(args) -> Result<Value> { finalize::info_set(args, InfoSlot::Atexit) }
        #[getter("index")]
        fn index(args) -> Result<Value> { finalize::info_get(args, InfoSlot::Index) }
        #[setter("index")]
        fn set_index(args) -> Result<Value> { finalize::info_set(args, InfoSlot::Index) }
    }
}
