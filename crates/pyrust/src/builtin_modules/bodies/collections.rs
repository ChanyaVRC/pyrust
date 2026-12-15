// `collections` — 100% native-Rust implementation of CPython 3.12's
// `Lib/collections/__init__.py` (issue #3500) plus the `_collections`
// accelerators it imports; there is no Python-source injection. Included into
// `pub mod collections { … }` declared by `pyrust_builtin_modules!` in
// `builtin_modules/mod.rs`.
//
// Python-visible classes and callables stay declared here while focused files
// under `bodies/collections/` implement each domain:
//
// - `backing`: shared dict-subclass backing, views, and mapping protocol;
// - `canonical_identity`: generation-aware weak identities for native classes;
// - `module_setup`: post-import wiring (ABC bases, aliases, namespace, tagging);
// - `counter` / `counter_algebra` / `most_common`: `Counter` methods and multiset ops;
// - `defaultdict`: `defaultdict` methods;
// - `deque` / `deque_methods` / `native_iterators`: `deque` storage, iterators, methods;
// - `namedtuple`: the `namedtuple()` factory and the `_tuplegetter` descriptor;
// - `ordered_dict`: `OrderedDict` (a port of `Objects/odictobject.c`);
// - `chain_map` / `user_dict` / `user_list` / `user_string`: the pure-Python classes;
// - `args` / `protocol`: CPython `def` argument binding and Python-protocol helpers;
// - `support`: shared `expect_self` receiver helper.
//
// Reference: <https://docs.python.org/3/library/collections.html>

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{
    Interpreter, IterSrcBuf, MapIter, NativeIterFrame, NativeIteratorClass, class_is_subclass_of,
    coerce_subclass_backing, invoke_class_method, key_to_value, lookup_class_attr,
    value_from_bigint, value_type_name_str,
};
use crate::value::{
    InstanceAttrs, PyBigInt, PyClass, PyDict, PyInstance, PyKey, Value, ValueKind, key_repr,
};
use pyrust_derive::pyrust_module;

#[path = "collections/args.rs"]
mod args;
#[path = "collections/chain_map.rs"]
mod chain_map;
#[path = "collections/docs.rs"]
mod docs;
#[path = "collections/most_common.rs"]
mod most_common;
#[path = "collections/namedtuple.rs"]
mod namedtuple;
pub(crate) use namedtuple::{GeneratedNew, generated_new, set_generated_new_annotations};
#[path = "collections/native_iterators.rs"]
mod native_iterators;
#[path = "collections/ordered_dict.rs"]
mod ordered_dict;
#[path = "collections/protocol.rs"]
mod protocol;
#[path = "collections/user_dict.rs"]
mod user_dict;
#[path = "collections/user_list.rs"]
mod user_list;
#[path = "collections/user_string.rs"]
mod user_string;

include!("collections/backing.rs");
include!("collections/canonical_identity.rs");
include!("collections/counter.rs");
include!("collections/counter_algebra.rs");
include!("collections/defaultdict.rs");
include!("collections/deque.rs");
include!("collections/deque_methods.rs");
include!("collections/deque_ops.rs");
include!("collections/module_setup.rs");
include!("collections/support.rs");

pyrust_module! {
    #[py_name = "_deque_iterator.__new__"]
    fn deque_iterator_new(args) -> Result<Value> {
        native_deque_iterator_new(_interp, args, NativeIteratorClass::Deque)
    }

    #[py_name = "_deque_iterator.__getattribute__"]
    fn deque_iterator_getattribute(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(
            args,
            NativeIteratorClass::Deque,
            "__getattribute__",
        )
    }

    #[py_name = "_deque_iterator.__iter__"]
    fn deque_iterator_iter(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(args, NativeIteratorClass::Deque, "__iter__")
    }

    #[py_name = "_deque_iterator.__next__"]
    fn deque_iterator_next(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(args, NativeIteratorClass::Deque, "__next__")
    }

    #[py_name = "_deque_iterator.__length_hint__"]
    fn deque_iterator_length_hint(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(
            args,
            NativeIteratorClass::Deque,
            "__length_hint__",
        )
    }

    #[py_name = "_deque_iterator.__reduce__"]
    fn deque_iterator_reduce(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(args, NativeIteratorClass::Deque, "__reduce__")
    }

    #[py_name = "_deque_reverse_iterator.__new__"]
    fn deque_reverse_iterator_new(args) -> Result<Value> {
        native_deque_iterator_new(_interp, args, NativeIteratorClass::DequeReverse)
    }

    #[py_name = "_deque_reverse_iterator.__getattribute__"]
    fn deque_reverse_iterator_getattribute(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(
            args,
            NativeIteratorClass::DequeReverse,
            "__getattribute__",
        )
    }

    #[py_name = "_deque_reverse_iterator.__iter__"]
    fn deque_reverse_iterator_iter(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(args, NativeIteratorClass::DequeReverse, "__iter__")
    }

    #[py_name = "_deque_reverse_iterator.__next__"]
    fn deque_reverse_iterator_next(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(args, NativeIteratorClass::DequeReverse, "__next__")
    }

    #[py_name = "_deque_reverse_iterator.__length_hint__"]
    fn deque_reverse_iterator_length_hint(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(
            args,
            NativeIteratorClass::DequeReverse,
            "__length_hint__",
        )
    }

    #[py_name = "_deque_reverse_iterator.__reduce__"]
    fn deque_reverse_iterator_reduce(args) -> Result<Value> {
        _interp.call_native_iterator_unbound(
            args,
            NativeIteratorClass::DequeReverse,
            "__reduce__",
        )
    }

    fn _counter_repeat_entry(args) -> Result<Value> {
        counter_repeat_entry(_interp, args, FN_NAME)
    }

    fn _deque_readonly_maxlen(_args) -> Result<Value> {
        Err(PyError::named(
            "AttributeError",
            "attribute 'maxlen' of 'collections.deque' objects is not writable".to_string(),
        ))
    }

    fn _counter_fromkeys(args) -> Result<Value> {
        counter_fromkeys(args)
    }

    /// `namedtuple(typename, field_names, *, rename=False, defaults=None, module=None)`.
    fn namedtuple(args) -> Result<Value> {
        namedtuple::namedtuple(_interp, args)
    }

    #[py_name = "_namedtuple.__new__"]
    fn namedtuple_new(args) -> Result<Value> {
        namedtuple::tuple_new_method(_interp, args)
    }

    #[py_name = "_namedtuple._make"]
    fn namedtuple_make(args) -> Result<Value> {
        namedtuple::make_method(_interp, args)
    }

    #[py_name = "_namedtuple._replace"]
    fn namedtuple_replace(args) -> Result<Value> {
        namedtuple::replace_method(_interp, args)
    }

    #[py_name = "_namedtuple.__repr__"]
    fn namedtuple_repr(args) -> Result<Value> {
        namedtuple::repr_method(_interp, args)
    }

    #[py_name = "_namedtuple._asdict"]
    fn namedtuple_asdict(args) -> Result<Value> {
        namedtuple::asdict_method(_interp, args)
    }

    #[py_name = "_namedtuple.__getnewargs__"]
    fn namedtuple_getnewargs(args) -> Result<Value> {
        namedtuple::getnewargs_method(_interp, args)
    }

    class _tuplegetter {
        fn __new__(args) -> Result<Value> {
            namedtuple::tuplegetter_new(_interp, args)
        }

        fn __get__(args) -> Result<Value> {
            let _ = _interp;
            namedtuple::tuplegetter_get(args)
        }

        fn __set__(_args) -> Result<Value> {
            let _ = _interp;
            namedtuple::tuplegetter_set(false)
        }

        fn __delete__(_args) -> Result<Value> {
            let _ = _interp;
            namedtuple::tuplegetter_set(true)
        }

        fn __reduce__(args) -> Result<Value> {
            namedtuple::tuplegetter_reduce(_interp, args)
        }

        #[getter("__doc__")]
        fn tuplegetter_doc(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            namedtuple::tuplegetter_doc(self_val.0)
        }

        #[setter("__doc__")]
        fn tuplegetter_set_doc(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            namedtuple::tuplegetter_set_doc(self_val.0, value.0)
        }
    }

    class OrderedDict {
        fn __init__(args) -> Result<Value> {
            ordered_dict::init(_interp, args)
        }

        fn update(args) -> Result<Value> {
            ordered_dict::update(_interp, args)
        }

        fn popitem(args) -> Result<Value> {
            ordered_dict::popitem(_interp, args)
        }

        fn move_to_end(args) -> Result<Value> {
            ordered_dict::move_to_end(_interp, args)
        }

        fn __reversed__(args) -> Result<Value> {
            ordered_dict::reversed(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            ordered_dict::richcompare(_interp, args, BinaryOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            ordered_dict::richcompare(_interp, args, BinaryOp::Ne)
        }

        fn __repr__(args) -> Result<Value> {
            ordered_dict::od_repr(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            ordered_dict::reduce(_interp, args)
        }

        fn copy(args) -> Result<Value> {
            ordered_dict::copy(_interp, args)
        }

        fn __or__(args) -> Result<Value> {
            ordered_dict::or(_interp, args)
        }

        fn __ror__(args) -> Result<Value> {
            ordered_dict::ror(_interp, args)
        }

        fn __ior__(args) -> Result<Value> {
            ordered_dict::ior(_interp, args)
        }

        #[classmethod]
        fn fromkeys(args) -> Result<Value> {
            ordered_dict::fromkeys(_interp, args)
        }
    }

    class Counter {
        fn __init__(args) -> Result<Value> {
            counter_init(_interp, args, FN_NAME)
        }

        fn __getitem__(args) -> Result<Value> {
            counter_getitem(_interp, args, FN_NAME)
        }

        fn __missing__(args) -> Result<Value> {
            let _ = _interp;
            counter_missing(args)
        }

        fn __reduce__(args) -> Result<Value> {
            counter_reduce(_interp, args, FN_NAME)
        }

        fn __setitem__(args) -> Result<Value> {
            dict_subclass_setitem(_interp, args, FN_NAME, "Counter")
        }

        fn __delitem__(args) -> Result<Value> {
            counter_delitem(_interp, args, FN_NAME)
        }

        fn __contains__(args) -> Result<Value> {
            dict_subclass_contains(_interp, args, FN_NAME, "Counter")
        }

        fn __len__(args) -> Result<Value> {
            dict_subclass_len(args, FN_NAME, "Counter")
        }

        fn __iter__(args) -> Result<Value> {
            dict_subclass_iter(args, FN_NAME, "Counter")
        }

        fn __repr__(args) -> Result<Value> {
            counter_repr(_interp, args, FN_NAME)
        }

        fn most_common(args) -> Result<Value> {
            counter_most_common(_interp, args, FN_NAME)
        }

        fn elements(args) -> Result<Value> {
            counter_elements(_interp, args, FN_NAME)
        }

        fn update(args) -> Result<Value> {
            apply_delta::<false>(_interp, args, FN_NAME)
        }

        fn subtract(args) -> Result<Value> {
            apply_delta::<true>(_interp, args, FN_NAME)
        }

        fn total(args) -> Result<Value> {
            counter_total(_interp, args, FN_NAME)
        }

        fn copy(args) -> Result<Value> {
            counter_copy(args, FN_NAME)
        }

        fn get(args) -> Result<Value> {
            dict_subclass_get(_interp, args, FN_NAME, "Counter")
        }

        fn keys(args) -> Result<Value> {
            dict_subclass_view(args, FN_NAME, "Counter", "keys")
        }

        fn values(args) -> Result<Value> {
            dict_subclass_view(args, FN_NAME, "Counter", "values")
        }

        fn items(args) -> Result<Value> {
            dict_subclass_view(args, FN_NAME, "Counter", "items")
        }

        fn __add__(args) -> Result<Value> {
            counter_binop(_interp, args, CounterOp::Add)
        }

        fn __sub__(args) -> Result<Value> {
            counter_binop(_interp, args, CounterOp::Sub)
        }

        fn __and__(args) -> Result<Value> {
            counter_binop(_interp, args, CounterOp::And)
        }

        fn __or__(args) -> Result<Value> {
            counter_binop(_interp, args, CounterOp::Or)
        }

        fn __pos__(args) -> Result<Value> {
            counter_unary(_interp, args, CounterUnaryOp::Positive)
        }

        fn __neg__(args) -> Result<Value> {
            counter_unary(_interp, args, CounterUnaryOp::Negative)
        }

        fn __eq__(args) -> Result<Value> {
            counter_compare(_interp, args, CounterCompareOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            counter_compare(_interp, args, CounterCompareOp::Ne)
        }

        fn __le__(args) -> Result<Value> {
            counter_compare(_interp, args, CounterCompareOp::Le)
        }

        fn __lt__(args) -> Result<Value> {
            counter_compare(_interp, args, CounterCompareOp::Lt)
        }

        fn __ge__(args) -> Result<Value> {
            counter_compare(_interp, args, CounterCompareOp::Ge)
        }

        fn __gt__(args) -> Result<Value> {
            counter_compare(_interp, args, CounterCompareOp::Gt)
        }

        fn __iadd__(args) -> Result<Value> {
            counter_inplace_op(_interp, args, CounterOp::Add)
        }

        fn __isub__(args) -> Result<Value> {
            counter_inplace_op(_interp, args, CounterOp::Sub)
        }

        fn __iand__(args) -> Result<Value> {
            counter_inplace_op(_interp, args, CounterOp::And)
        }

        fn __ior__(args) -> Result<Value> {
            counter_inplace_op(_interp, args, CounterOp::Or)
        }
    }

    class defaultdict {
        fn __init__(args) -> Result<Value> {
            defaultdict_init(_interp, args, FN_NAME)
        }

        fn __getitem__(args) -> Result<Value> {
            defaultdict_getitem(_interp, args, FN_NAME)
        }

        fn __missing__(args) -> Result<Value> {
            defaultdict_missing(_interp, args, FN_NAME)
        }

        fn __setitem__(args) -> Result<Value> {
            dict_subclass_setitem(_interp, args, FN_NAME, "defaultdict")
        }

        fn __contains__(args) -> Result<Value> {
            dict_subclass_contains(_interp, args, FN_NAME, "defaultdict")
        }

        fn __len__(args) -> Result<Value> {
            dict_subclass_len(args, FN_NAME, "defaultdict")
        }

        fn __iter__(args) -> Result<Value> {
            dict_subclass_iter(args, FN_NAME, "defaultdict")
        }

        fn __repr__(args) -> Result<Value> {
            defaultdict_repr(args, FN_NAME)
        }

        fn get(args) -> Result<Value> {
            dict_subclass_get(_interp, args, FN_NAME, "defaultdict")
        }

        fn keys(args) -> Result<Value> {
            dict_subclass_view(args, FN_NAME, "defaultdict", "keys")
        }

        fn values(args) -> Result<Value> {
            dict_subclass_view(args, FN_NAME, "defaultdict", "values")
        }

        fn items(args) -> Result<Value> {
            dict_subclass_view(args, FN_NAME, "defaultdict", "items")
        }

        fn copy(args) -> Result<Value> {
            defaultdict_copy(args, FN_NAME)
        }

        fn __copy__(args) -> Result<Value> {
            defaultdict_dunder_copy(args, FN_NAME)
        }

        fn __reduce__(args) -> Result<Value> {
            defaultdict_reduce(_interp, args, FN_NAME)
        }

        fn __or__(args) -> Result<Value> {
            defaultdict_or_impl(_interp, args, false)
        }

        fn __ror__(args) -> Result<Value> {
            defaultdict_or_impl(_interp, args, true)
        }
    }

    class deque {
        fn __init__(args) -> Result<Value> {
            deque_init(_interp, args, FN_NAME)
        }

        fn append(args) -> Result<Value> {
            deque_append_end(args, FN_NAME, false)
        }

        fn appendleft(args) -> Result<Value> {
            deque_append_end(args, FN_NAME, true)
        }

        fn pop(args) -> Result<Value> {
            deque_pop_end(args, FN_NAME, false)
        }

        fn popleft(args) -> Result<Value> {
            deque_pop_end(args, FN_NAME, true)
        }

        fn extend(args) -> Result<Value> {
            let (inst, arg) = expect_self_one_arg(args, FN_NAME)?;
            deque_extend_iterable(_interp, &inst, arg, false)
        }

        fn extendleft(args) -> Result<Value> {
            let (inst, arg) = expect_self_one_arg(args, FN_NAME)?;
            deque_extend_iterable(_interp, &inst, arg, true)
        }

        fn rotate(args) -> Result<Value> {
            deque_rotate(_interp, args, FN_NAME)
        }

        fn clear(args) -> Result<Value> {
            deque_clear(args, FN_NAME)
        }

        fn copy(args) -> Result<Value> {
            let inst = expect_self_no_args(args, FN_NAME)?;
            deque_shallow_copy_instance(&inst)
        }

        fn __copy__(args) -> Result<Value> {
            let inst = validate_collection_no_arg_method(
                args,
                CanonicalCollectionKind::Deque,
                "__copy__",
                "deque",
                "collections.deque",
            )?;
            deque_shallow_copy_instance(&inst)
        }

        fn __reduce__(args) -> Result<Value> {
            deque_reduce(_interp, args)
        }

        fn count(args) -> Result<Value> {
            deque_count(_interp, args, FN_NAME)
        }

        fn remove(args) -> Result<Value> {
            deque_remove(_interp, args, FN_NAME)
        }

        fn reverse(args) -> Result<Value> {
            let inst = expect_self_no_args(args, FN_NAME)?;
            let items = deque_items_data(&inst)?;
            items.borrow_mut().make_contiguous().reverse();
            Ok(Value::none())
        }

        fn index(args) -> Result<Value> {
            deque_index(_interp, args, FN_NAME)
        }

        fn insert(args) -> Result<Value> {
            deque_insert(_interp, args, FN_NAME)
        }

        fn __len__(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            if args.len() != 1 {
                return Err(PyError::named(
                    "TypeError",
                    format!("expected 0 arguments, got {}", args.len() - 1),
                ));
            }
            if let Some(len) = pyrust_builtins::deque_storage::try_instance_len(&inst.borrow()) {
                return Ok(Value::int(len as i64));
            }
            Ok(Value::int(deque_items_data(&inst)?.borrow().len() as i64))
        }

        fn __getitem__(args) -> Result<Value> {
            deque_getitem(_interp, args, FN_NAME)
        }

        fn __setitem__(args) -> Result<Value> {
            deque_setitem(_interp, args, FN_NAME)
        }

        fn __delitem__(args) -> Result<Value> {
            deque_delitem(_interp, args, FN_NAME)
        }

        fn __contains__(args) -> Result<Value> {
            deque_contains(_interp, args, FN_NAME)
        }

        fn __iter__(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            deque_iterator(&inst, false)
        }

        fn __reversed__(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            deque_iterator(&inst, true)
        }

        fn __repr__(args) -> Result<Value> {
            deque_repr(_interp, args, FN_NAME)
        }

        fn __eq__(args) -> Result<Value> {
            deque_eq(_interp, args, FN_NAME)
        }

        fn __lt__(args) -> Result<Value> {
            deque_ordering_compare(_interp, args, FN_NAME, BinaryOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            deque_ordering_compare(_interp, args, FN_NAME, BinaryOp::Le)
        }

        fn __gt__(args) -> Result<Value> {
            deque_ordering_compare(_interp, args, FN_NAME, BinaryOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            deque_ordering_compare(_interp, args, FN_NAME, BinaryOp::Ge)
        }

        fn __add__(args) -> Result<Value> {
            let _inst = expect_self(args, FN_NAME)?;
            if args.len() != 2 {
                return Err(PyError::named(
                    "TypeError",
                    format!("{FN_NAME}() takes exactly 1 argument"),
                ));
            }
            deque_concat_values(&args[0].value, &args[1].value)
        }

        fn __iadd__(args) -> Result<Value> {
            let (inst, other) = expect_self_one_arg(args, FN_NAME)?;
            deque_extend_iterable(_interp, &inst, other, false)?;
            Ok(args[0].value.clone())
        }

        fn __mul__(args) -> Result<Value> {
            deque_repeat(_interp, args, FN_NAME)
        }

        fn __rmul__(args) -> Result<Value> {
            deque_repeat(_interp, args, FN_NAME)
        }

        fn __imul__(args) -> Result<Value> {
            deque_imul(_interp, args, FN_NAME)
        }
    }

    class ChainMap {
        fn __init__(args) -> Result<Value> {
            chain_map::init(_interp, args)
        }

        fn __missing__(args) -> Result<Value> {
            chain_map::missing(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            chain_map::get_item(_interp, args)
        }

        fn get(args) -> Result<Value> {
            chain_map::get(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            chain_map::length(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            chain_map::iterate(_interp, args)
        }

        fn __contains__(args) -> Result<Value> {
            chain_map::has(_interp, args)
        }

        fn __bool__(args) -> Result<Value> {
            chain_map::truth(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            chain_map::chain_repr(_interp, args)
        }

        fn copy(args) -> Result<Value> {
            chain_map::copy(_interp, args, "ChainMap.copy")
        }

        fn new_child(args) -> Result<Value> {
            chain_map::new_child(_interp, args)
        }

        #[getter]
        fn parents(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            chain_map::parents(_interp, self_val.0)
        }

        fn __setitem__(args) -> Result<Value> {
            chain_map::set_item(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            chain_map::del_item(_interp, args)
        }

        fn popitem(args) -> Result<Value> {
            chain_map::popitem(_interp, args)
        }

        fn pop(args) -> Result<Value> {
            chain_map::pop(_interp, args)
        }

        fn clear(args) -> Result<Value> {
            chain_map::clear(_interp, args)
        }

        fn __ior__(args) -> Result<Value> {
            chain_map::ior(_interp, args)
        }

        fn __or__(args) -> Result<Value> {
            let mapping = abc_class(_interp, "Mapping")?;
            chain_map::or(_interp, args, mapping)
        }

        fn __ror__(args) -> Result<Value> {
            let mapping = abc_class(_interp, "Mapping")?;
            chain_map::ror(_interp, args, mapping)
        }

        #[classmethod]
        fn fromkeys(args) -> Result<Value> {
            chain_map::fromkeys(_interp, args)
        }
    }

    class UserDict {
        fn __init__(args) -> Result<Value> {
            user_dict::init(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            user_dict::length(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            user_dict::get_item(_interp, args)
        }

        fn __setitem__(args) -> Result<Value> {
            user_dict::set_item(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            user_dict::del_item(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            user_dict::iterate(_interp, args)
        }

        fn __contains__(args) -> Result<Value> {
            user_dict::has(_interp, args)
        }

        fn get(args) -> Result<Value> {
            user_dict::get(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            user_dict::user_repr(_interp, args)
        }

        fn __or__(args) -> Result<Value> {
            user_dict::or(_interp, args)
        }

        fn __ror__(args) -> Result<Value> {
            user_dict::ror(_interp, args)
        }

        fn __ior__(args) -> Result<Value> {
            user_dict::ior(_interp, args)
        }

        fn __copy__(args) -> Result<Value> {
            user_dict::dunder_copy(
                _interp,
                args,
                "UserDict.__copy__",
                user_dict::copy_dict_data,
            )
        }

        fn copy(args) -> Result<Value> {
            user_dict::copy(_interp, args)
        }

        #[classmethod]
        fn fromkeys(args) -> Result<Value> {
            user_dict::fromkeys(_interp, args)
        }
    }

    class UserList {
        fn __init__(args) -> Result<Value> {
            user_list::init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            user_list::user_repr(_interp, args)
        }

        fn __lt__(args) -> Result<Value> {
            user_list::compare(_interp, args, "UserList.__lt__", BinaryOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            user_list::compare(_interp, args, "UserList.__le__", BinaryOp::Le)
        }

        fn __eq__(args) -> Result<Value> {
            user_list::compare(_interp, args, "UserList.__eq__", BinaryOp::Eq)
        }

        fn __gt__(args) -> Result<Value> {
            user_list::compare(_interp, args, "UserList.__gt__", BinaryOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            user_list::compare(_interp, args, "UserList.__ge__", BinaryOp::Ge)
        }

        fn __contains__(args) -> Result<Value> {
            user_list::has(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            user_list::length(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            user_list::get_item(_interp, args)
        }

        fn __setitem__(args) -> Result<Value> {
            user_list::set_item(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            user_list::del_item(_interp, args)
        }

        fn __add__(args) -> Result<Value> {
            user_list::add(_interp, args)
        }

        fn __radd__(args) -> Result<Value> {
            user_list::radd(_interp, args)
        }

        fn __iadd__(args) -> Result<Value> {
            user_list::iadd(_interp, args)
        }

        fn __mul__(args) -> Result<Value> {
            user_list::mul(_interp, args)
        }

        fn __imul__(args) -> Result<Value> {
            user_list::imul(_interp, args)
        }

        fn __copy__(args) -> Result<Value> {
            user_dict::dunder_copy(
                _interp,
                args,
                "UserList.__copy__",
                user_list::copy_list_data,
            )
        }

        fn append(args) -> Result<Value> {
            user_list::delegate_none(_interp, args, &USER_LIST_APPEND, "append")
        }

        fn insert(args) -> Result<Value> {
            user_list::delegate_none(_interp, args, &USER_LIST_INSERT, "insert")
        }

        fn pop(args) -> Result<Value> {
            user_list::pop(_interp, args)
        }

        fn remove(args) -> Result<Value> {
            user_list::delegate_none(_interp, args, &USER_LIST_REMOVE, "remove")
        }

        fn clear(args) -> Result<Value> {
            user_list::delegate_none(_interp, args, &USER_LIST_CLEAR, "clear")
        }

        fn copy(args) -> Result<Value> {
            user_list::copy(_interp, args)
        }

        fn count(args) -> Result<Value> {
            user_list::delegate(_interp, args, &USER_LIST_COUNT, "count")
        }

        fn index(args) -> Result<Value> {
            user_list::delegate(_interp, args, &USER_LIST_INDEX, "index")
        }

        fn reverse(args) -> Result<Value> {
            user_list::delegate_none(_interp, args, &USER_LIST_REVERSE, "reverse")
        }

        fn sort(args) -> Result<Value> {
            user_list::sort(_interp, args)
        }

        fn extend(args) -> Result<Value> {
            user_list::extend(_interp, args)
        }
    }

    class UserString {
        fn __init__(args) -> Result<Value> {
            user_string::init(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            user_string::convert(_interp, args, "UserString.__str__", "str")
        }

        fn __repr__(args) -> Result<Value> {
            user_string::convert(_interp, args, "UserString.__repr__", "repr")
        }

        fn __int__(args) -> Result<Value> {
            user_string::convert(_interp, args, "UserString.__int__", "int")
        }

        fn __float__(args) -> Result<Value> {
            user_string::convert(_interp, args, "UserString.__float__", "float")
        }

        fn __complex__(args) -> Result<Value> {
            user_string::convert(_interp, args, "UserString.__complex__", "complex")
        }

        fn __hash__(args) -> Result<Value> {
            user_string::convert(_interp, args, "UserString.__hash__", "hash")
        }

        fn __getnewargs__(args) -> Result<Value> {
            user_string::getnewargs(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            user_string::compare(_interp, args, "UserString.__eq__", BinaryOp::Eq)
        }

        fn __lt__(args) -> Result<Value> {
            user_string::compare(_interp, args, "UserString.__lt__", BinaryOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            user_string::compare(_interp, args, "UserString.__le__", BinaryOp::Le)
        }

        fn __gt__(args) -> Result<Value> {
            user_string::compare(_interp, args, "UserString.__gt__", BinaryOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            user_string::compare(_interp, args, "UserString.__ge__", BinaryOp::Ge)
        }

        fn __contains__(args) -> Result<Value> {
            user_string::has(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            user_string::convert(_interp, args, "UserString.__len__", "len")
        }

        fn __getitem__(args) -> Result<Value> {
            user_string::get_item(_interp, args)
        }

        fn __add__(args) -> Result<Value> {
            user_string::add(_interp, args)
        }

        fn __radd__(args) -> Result<Value> {
            user_string::radd(_interp, args)
        }

        fn __mul__(args) -> Result<Value> {
            user_string::mul(_interp, args)
        }

        fn __mod__(args) -> Result<Value> {
            user_string::modulo(_interp, args)
        }

        fn __rmod__(args) -> Result<Value> {
            user_string::rmodulo(_interp, args)
        }

        fn capitalize(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn casefold(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn center(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn count(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn removeprefix(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn removesuffix(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn encode(args) -> Result<Value> {
            user_string::encode(_interp, args)
        }

        fn endswith(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn expandtabs(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn find(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn format(args) -> Result<Value> {
            user_string::format(_interp, args)
        }

        fn format_map(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn index(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isalpha(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isalnum(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isascii(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isdecimal(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isdigit(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isidentifier(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn islower(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isnumeric(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isprintable(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isspace(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn istitle(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn isupper(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn join(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn ljust(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn lower(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn lstrip(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn partition(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn replace(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn rfind(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn rindex(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn rjust(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn rpartition(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn rstrip(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn split(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn rsplit(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn splitlines(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn startswith(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn strip(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn swapcase(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn title(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn translate(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn upper(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }

        fn zfill(args) -> Result<Value> {
            user_string::str_method(_interp, args, FN_NAME)
        }
    }
}

use args::Sig;

/// The docstrings of the native `collections` callables (by registry name).
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    match registry_key.strip_prefix("collections.")? {
        "namedtuple" => Some(Some(docs::NAMEDTUPLE)),
        _ => None,
    }
}

const USER_LIST_APPEND: Sig<'static> = Sig::plain("UserList.append", &["self", "item"]);
const USER_LIST_INSERT: Sig<'static> = Sig::plain("UserList.insert", &["self", "i", "item"]);
const USER_LIST_REMOVE: Sig<'static> = Sig::plain("UserList.remove", &["self", "item"]);
const USER_LIST_CLEAR: Sig<'static> = Sig::plain("UserList.clear", &["self"]);
const USER_LIST_COUNT: Sig<'static> = Sig::plain("UserList.count", &["self", "item"]);
const USER_LIST_INDEX: Sig<'static> = Sig::var_args("UserList.index", &["self", "item"]);
const USER_LIST_REVERSE: Sig<'static> = Sig::plain("UserList.reverse", &["self"]);
