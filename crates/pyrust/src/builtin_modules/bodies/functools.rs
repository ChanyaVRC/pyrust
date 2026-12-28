// `functools` module — body for the `functools` entry in
// `pyrust_builtin_modules!`. Owns the concrete functools APIs (`reduce`,
// `partial`, caching decorators, wrapper metadata helpers, `cmp_to_key`,
// `singledispatch`, and `total_ordering`).
//
// ## Design choices
//
// - `partial` and the `lru_cache` wrappers are real Python classes
//   (defined via `pyrust_module!`'s `class { … }` block) with
//   `__init__` / `__call__` dunders.  Instances flow through the
//   interpreter's standard PyInstance dispatch — calling `p(arg)`
//   finds `__call__` on the class and invokes it with `self`
//   prepended.
//
// - `cached_property` is a real class too, like CPython's pure-Python one
//   (issue #3816): instances keep `func` / `attrname` / `__doc__` in their
//   `__dict__`, and as a non-data descriptor the cached value in the owner
//   instance's `__dict__` shadows it after the first access.
//
// - `wraps(orig)` returns a `_wraps_partial` callable.  Calling it with
//   the wrapper function mutates that wrapper in place — copying the
//   WRAPPER_ASSIGNMENTS attrs (`__module__`/`__name__`/`__qualname__`/
//   `__annotations__`/`__doc__`, skipping any the original lacks),
//   merging `orig.__dict__`, and setting `__wrapped__` — then returns
//   the wrapper.  UserFunction exposes mutable overrides for all these
//   (`user_name`/`user_qualname`/`module`/`doc`/`attrs`/`annotations`
//   in `pyrust-core`), so the
//   wrapper stays a real function (`type(w).__name__ == "function"`).
//   `update_wrapper(wrapper, wrapped)` is the same operation exposed
//   directly.
//
// Reference: <https://docs.python.org/3/library/functools.html>

use std::any::Any;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::reject_keyword_args_expanded;
use crate::interpreter::{Interpreter, lookup_class_attr, object_class_singleton, value_class};
use crate::value::{
    InstanceAttrs, ModuleMutationState, PyClass, PyDict, PyInstance, PyKey, PyModule, Value,
    ValueKind,
};
use indexmap::IndexMap;
use pyrust_core::BuiltinTypeOps;
use pyrust_derive::pyrust_module;

pyrust_module! {
    constants {
        "WRAPPER_ASSIGNMENTS" => Value::tuple(vec![
            Value::string("__module__"),
            Value::string("__name__"),
            Value::string("__qualname__"),
            Value::string("__doc__"),
            Value::string("__annotations__"),
            Value::string("__type_params__"),
        ]),
        "WRAPPER_UPDATES" => Value::tuple(vec![
            Value::string("__dict__"),
        ]),
        "__all__" => Value::list(vec![
            Value::string("update_wrapper"),
            Value::string("wraps"),
            Value::string("WRAPPER_ASSIGNMENTS"),
            Value::string("WRAPPER_UPDATES"),
            Value::string("total_ordering"),
            Value::string("cache"),
            Value::string("cmp_to_key"),
            Value::string("lru_cache"),
            Value::string("reduce"),
            Value::string("partial"),
            Value::string("partialmethod"),
            Value::string("singledispatch"),
            Value::string("singledispatchmethod"),
            Value::string("cached_property"),
        ]),
    }

    /// CPython: functools.reduce(function, iterable[, initializer]).
    /// Apply `function` of two arguments cumulatively to the items of
    /// `iterable` — left-to-right — so as to reduce the iterable to a
    /// single value.  With `initializer`, it's placed before the items.
    /// <https://docs.python.org/3/library/functools.html#functools.reduce>
    fn reduce(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.len() < 2 || args.len() > 3 {
            // CPython raises `TypeError` for wrong-arity calls.
            return Err(PyError::named(
                "TypeError",
                format!("{FN_NAME}() takes 2 or 3 arguments"),
            ));
        }
        let func = args[0].value.clone();
        let iterator = crate::interpreter::make_iterator(_interp, &args[1].value)?;
        let mut acc = if args.len() == 3 {
            // Initializer supplied → it's the seed; the iterable is folded
            // onto it from the left.  This is the only branch that's
            // happy with an empty iterable.
            args[2].value.clone()
        } else {
            // No initializer → first item is the seed.  Empty iterable
            // is a hard error (mirrors CPython's TypeError text).
            match _interp.try_call_next(&iterator)? {
                Some(value) => value,
                None => {
                    return Err(PyError::named(
                        "TypeError",
                        // CPython's C `reduce` uses the bare `reduce()` here, with
                        // no `functools.` module prefix (unlike most other arity
                        // errors in this module, which carry the qualified name).
                        "reduce() of empty iterable with no initial value".to_string(),
                    ));
                }
            }
        };
        while let Some(item) = _interp.try_call_next(&iterator)? {
            acc = _interp.call_function_expanded(
                func.clone(),
                &[
                    ExpandedCallArg { name: None, value: acc },
                    ExpandedCallArg { name: None, value: item },
                ],
            )?;
        }
        Ok(acc)
    }

    /// CPython: functools.partial(func, /, *args, **kwargs).
    /// Returns a callable that pre-binds the leading positional and
    /// keyword arguments; subsequent calls append additional positional
    /// args and merge additional kwargs (caller wins on conflict — that
    /// matches CPython's `partial.__call__` semantics).
    /// <https://docs.python.org/3/library/functools.html#functools.partial>
    class partial {
        fn __new__(args) -> Result<Value> {
            partial_new(_interp, args)
        }

        /// `p(*args, **kwargs)` — pre-bind, then dispatch.  Pre-bound
        /// positional args come first, then call-site positional args.
        /// Kwargs merge with caller-wins semantics.
        fn __call__(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            let (func, bound_pos, bound_kw) = read_partial_state(&inst, FN_NAME)?;
            let user = &args[1..];
            let mut combined: Vec<ExpandedCallArg> =
                Vec::with_capacity(bound_pos.len() + user.len());
            for v in bound_pos {
                combined.push(ExpandedCallArg { name: None, value: v });
            }
            // Build the merged kwarg map keyed by name; caller's kwargs
            // overwrite pre-bound ones (matches CPython).
            let mut kw_map: IndexMap<String, Value> = IndexMap::new();
            for (k, v) in bound_kw {
                if let PyKey::Str(name) = k {
                    kw_map.insert(name.as_str().unwrap_or("").to_owned(), v);
                }
            }
            for a in user {
                match &a.name {
                    Some(n) => {
                        kw_map.insert(n.clone(), a.value.clone());
                    }
                    None => {
                        combined.push(ExpandedCallArg { name: None, value: a.value.clone() });
                    }
                }
            }
            for (name, value) in kw_map {
                combined.push(ExpandedCallArg { name: Some(name), value });
            }
            _interp.call_function_expanded(func, &combined)
        }

        /// `repr(partial(f, ...))` — `functools.partial(<func repr>, arg, kw=val)`.
        fn __repr__(args) -> Result<Value> {
            partial_repr(_interp, args, FN_NAME)
        }

        /// `(type(self), (func,), (func, args, keywords, __dict__ or None))`.
        fn __reduce__(args) -> Result<Value> {
            partial_reduce(args, FN_NAME)
        }

        /// Restore `(func, args, keywords, namespace)` produced by `__reduce__`.
        fn __setstate__(args) -> Result<Value> {
            partial_setstate(_interp, args, FN_NAME)
        }

        #[classmethod]
        fn __class_getitem__(
            #[positional_only] cls: PyValueRef<'_>,
            #[varargs] rest: &[Value],
        ) -> Result<Value> {
            let _ = _interp;
            partial_class_getitem(cls.0, rest)
        }

        #[getter("func")]
        fn get_func(args) -> Result<Value> {
            partial_get_member(args, PARTIAL_FUNC_SLOT, FN_NAME)
        }

        #[setter("func")]
        fn set_func(_args) -> Result<Value> {
            Err(partial_readonly_attribute())
        }

        #[getter("args")]
        fn get_args(args) -> Result<Value> {
            partial_get_member(args, PARTIAL_ARGS_SLOT, FN_NAME)
        }

        #[setter("args")]
        fn set_args(_args) -> Result<Value> {
            Err(partial_readonly_attribute())
        }

        #[getter("keywords")]
        fn get_keywords(args) -> Result<Value> {
            partial_get_member(args, PARTIAL_KEYWORDS_SLOT, FN_NAME)
        }

        #[setter("keywords")]
        fn set_keywords(_args) -> Result<Value> {
            Err(partial_readonly_attribute())
        }
    }

    /// CPython: functools.lru_cache(maxsize=128, typed=False).
    /// May be used as `@lru_cache`, `@lru_cache()`, or
    /// `@lru_cache(maxsize=N, typed=T)`.  In the bare form the next
    /// positional arg is the function itself (callable) and we apply
    /// the defaults; in the parenthesised forms we return a decorator
    /// factory (`_lru_cache_factory`) that takes the function on its
    /// next call.
    /// <https://docs.python.org/3/library/functools.html#functools.lru_cache>
    fn lru_cache(args) -> Result<Value> {
        let (generation, args) = split_generation_arg(args, FN_NAME)?;
        lru_cache_entry(_interp, generation, args, "lru_cache")
    }

    /// Wrapper class produced by `lru_cache(func)` (or
    /// `lru_cache(maxsize=N)(func)`).  Callable; on each call builds a
    /// key from the args, returns the cached value on hit, computes &
    /// stores on miss.  LRU eviction when `maxsize` is bounded.
    class _lru_cache_wrapper {
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            // Private constructor — only this module's helpers construct
            // instances of this class (seeding attrs directly via
            // `make_lru_wrapper`).  Reject any user-provided arguments so
            // calling `_lru_cache_wrapper(...)` from outside this module
            // fails loudly rather than producing a broken instance.
            reject_extra_args(args, FN_NAME)
        }

        fn __call__(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            let user = &args[1..];
            let (func, maxsize, typed) = {
                let borrow = inst.borrow();
                let func = borrow
                    .attrs
                    .get("_func")
                    .cloned()
                    .ok_or_else(|| internal(FN_NAME))?;
                let maxsize = match borrow.attrs.get("_maxsize").map(|v| v.kind()) {
                    Some(ValueKind::Int(n)) => Some(n),
                    Some(ValueKind::None) | None => None,
                    _ => return Err(internal(FN_NAME)),
                };
                let typed = matches!(
                    borrow.attrs.get("_typed").map(|v| v.kind()),
                    Some(ValueKind::Bool(true))
                );
                (func, maxsize, typed)
            };

            // CPython's maxsize=0 wrapper is a statistics-only pass-through:
            // it does not hash the arguments (so even an unhashable list is
            // accepted), and every call is a miss.
            if maxsize == Some(0) {
                bump_counter(&inst, "_misses");
                return _interp.call_function_expanded(func, user);
            }

            let key = build_key(_interp, user, typed)?;
            let cache = lru_cache_value(&inst, FN_NAME)?;
            if let Some((_index, entry)) = _interp.dict_lookup(&cache, &key)? {
                let (value, node_id) = decode_cache_entry(entry, maxsize.is_some(), FN_NAME)?;
                // A bounded cache of size one has only one live node, which is
                // necessarily already the MRU node. Avoid cloning/downcasting
                // the private link state for this common steady-hit case.
                if maxsize != Some(1)
                    && let Some(node_id) = node_id
                {
                    with_lru_links(&inst, FN_NAME, |links| links.promote(node_id))?;
                }
                bump_counter(&inst, "_hits");
                return Ok(value);
            }

            // Miss: compute, insert, evict if over capacity.
            bump_counter(&inst, "_misses");
            let result = _interp.call_function_expanded(func, user)?;
            insert_cache(_interp, &inst, key, result.clone(), maxsize, FN_NAME)?;
            Ok(result)
        }

        /// Method descriptor: instance access binds `wrapper` like a plain
        /// function (CPython's `lru_cache_descr_get`), class access returns it.
        fn __get__(args) -> Result<Value> {
            let _ = expect_self(args, FN_NAME)?;
            match args {
                [this, obj] | [this, obj, _] if obj.value.is_none() => Ok(this.value.clone()),
                [this, obj] | [this, obj, _] => Ok(pyrust_builtins::classmethod::bound_method_any(
                    this.value.clone(),
                    obj.value.clone(),
                )),
                _ => Err(PyError::named(
                    "TypeError",
                    format!("expected 2 to 3 arguments, got {}", args.len() - 1),
                )),
            }
        }

        /// `wrapper.cache_clear()` — drop all cached entries and reset the
        /// hit/miss counters.  Matches CPython's API.
        fn cache_clear(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            {
                let mut borrow = inst.borrow_mut();
                borrow
                    .attrs
                    .insert("_cache", Value::dict(PyDict::default()));
                borrow.attrs.insert("_hits", Value::int(0));
                borrow.attrs.insert("_misses", Value::int(0));
            }
            with_lru_links(&inst, FN_NAME, LruLinks::clear)?;
            let _ = _interp;
            Ok(Value::none())
        }

        /// `wrapper.cache_info()` — return a `CacheInfo(hits, misses,
        /// maxsize, currsize)` named-tuple.  `currsize` is the number of
        /// live cache entries; `maxsize` is the configured bound (`None`
        /// for unbounded / `functools.cache`).
        fn cache_info(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            let (class, hits, misses, maxsize, currsize) = {
                let borrow = inst.borrow();
                let class = borrow
                    .attrs
                    .get("_cache_info_class")
                    .cloned()
                    .ok_or_else(|| internal(FN_NAME))?;
                let hits = counter_value(&borrow.attrs, "_hits");
                let misses = counter_value(&borrow.attrs, "_misses");
                let maxsize = borrow
                    .attrs
                    .get("_maxsize")
                    .cloned()
                    .unwrap_or_else(Value::none);
                let currsize = borrow
                    .attrs
                    .get("_cache")
                    .and_then(|v| v.as_dict().map(|d| d.len()))
                    .unwrap_or(0) as i64;
                (class, hits, misses, maxsize, currsize)
            };
            make_cache_info(_interp, class, hits, misses, maxsize, currsize)
        }

        /// `wrapper.cache_parameters()` — return `{'maxsize': ..., 'typed': ...}`
        /// matching CPython 3.9+ (`functools.lru_cache` / `functools.cache`).
        fn cache_parameters(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            reject_extra_args(args, FN_NAME)?;
            let (maxsize, typed) = {
                let borrow = inst.borrow();
                let maxsize = borrow
                    .attrs
                    .get("_maxsize_param")
                    .cloned()
                    .unwrap_or_else(Value::none);
                let typed = borrow
                    .attrs
                    .get("_typed_param")
                    .cloned()
                    .unwrap_or_else(|| Value::bool_(false));
                (maxsize, typed)
            };
            let _ = _interp;
            let mut dict = PyDict::default();
            dict.insert(PyKey::str_from("maxsize"), maxsize);
            dict.insert(PyKey::str_from("typed"), typed);
            Ok(Value::dict(dict))
        }
    }

    /// Decorator factory produced by `lru_cache(maxsize=N)` /
    /// `lru_cache()`.  Calling it with the user's function returns the
    /// real `_lru_cache_wrapper`.
    class _lru_cache_factory {
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            // Private constructor — `lru_cache(...)` constructs these
            // factories via `make_lru_factory`.  Reject user args so a
            // stray `_lru_cache_factory(...)` call fails loudly.
            reject_extra_args(args, FN_NAME)
        }

        fn __call__(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            let user = &args[1..];
            if user.len() != 1 {
                return Err(PyError::named(
                    "TypeError",
                    format!("{FN_NAME}() takes exactly 1 argument"),
                ));
            }
            let (generation, maxsize, typed, params) = {
                let borrow = inst.borrow();
                let generation = borrow
                    .attrs
                    .get("_generation")
                    .cloned()
                    .ok_or_else(|| internal(FN_NAME))?;
                let maxsize = match borrow.attrs.get("_maxsize").map(|v| v.kind()) {
                    Some(ValueKind::Int(n)) => Some(n),
                    Some(ValueKind::None) | None => None,
                    _ => return Err(internal(FN_NAME)),
                };
                let typed = matches!(
                    borrow.attrs.get("_typed").map(|v| v.kind()),
                    Some(ValueKind::Bool(true))
                );
                let params = LruParams {
                    maxsize: borrow
                        .attrs
                        .get("_maxsize_param")
                        .cloned()
                        .ok_or_else(|| internal(FN_NAME))?,
                    typed: borrow
                        .attrs
                        .get("_typed_param")
                        .cloned()
                        .ok_or_else(|| internal(FN_NAME))?,
                };
                (generation, maxsize, typed, params)
            };
            let (wrapper_class, cache_info_class) =
                lru_wrapper_classes(_interp, &generation)?;
            make_updated_lru_wrapper(
                _interp,
                wrapper_class,
                cache_info_class,
                user[0].value.clone(),
                maxsize,
                typed,
                params,
            )
        }
    }

    /// CPython: functools.update_wrapper(wrapper, wrapped,
    /// assigned=WRAPPER_ASSIGNMENTS, updated=WRAPPER_UPDATES).
    /// Mutates `wrapper` to look like `wrapped`: copies the
    /// WRAPPER_ASSIGNMENTS attrs (skipping any the wrapped object lacks),
    /// merges `wrapped.__dict__` into `wrapper.__dict__`, sets
    /// `wrapper.__wrapped__ = wrapped`, and returns `wrapper`.
    /// <https://docs.python.org/3/library/functools.html#functools.update_wrapper>
    fn update_wrapper(args) -> Result<Value> {
        let (wrapper, wrapped, assigned, updated) = parse_update_wrapper_args(FN_NAME, args)?;
        do_update_wrapper_with(_interp, &wrapper, &wrapped, assigned.as_ref(), updated.as_ref())?;
        Ok(wrapper)
    }

    /// CPython: functools.wraps(wrapped, assigned=WRAPPER_ASSIGNMENTS, updated=WRAPPER_UPDATES).
    /// Returns a decorator that, applied to `wrapper`, runs
    /// `update_wrapper(wrapper, wrapped, assigned, updated)` and returns the
    /// (mutated) wrapper.
    /// <https://docs.python.org/3/library/functools.html#functools.wraps>
    fn wraps(args) -> Result<Value> {
        let (generation, args) = split_generation_arg(args, FN_NAME)?;
        let (wrapped, assigned, updated) = parse_wraps_args(FN_NAME, args)?;
        let _ = _interp;
        make_wraps_partial(generation, wrapped, assigned, updated)
    }

    /// `wraps(wrapped)` returns one of these.  Calling it with the
    /// wrapper function mutates that wrapper (copying `wrapped`'s
    /// metadata) and returns it — so the decorated name stays a real
    /// function.
    class _wraps_partial {
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            // Private constructor — `wraps()` seeds attrs directly via
            // `make_wraps_partial`.  Reject user args so calling
            // `_wraps_partial(...)` from outside this module fails
            // loudly rather than producing a broken instance.
            reject_extra_args(args, FN_NAME)
        }

        fn __call__(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            let user = &args[1..];
            if user.len() != 1 {
                return Err(PyError::named(
                    "TypeError",
                    format!("{FN_NAME} expected exactly 1 argument"),
                ));
            }
            let (wrapped, assigned, updated) = {
                let borrow = inst.borrow();
                let wrapped = borrow
                    .attrs
                    .get("__wraps_func")
                    .cloned()
                    .ok_or_else(|| internal(FN_NAME))?;
                let assigned = borrow.attrs.get("__wraps_assigned").cloned();
                let updated = borrow.attrs.get("__wraps_updated").cloned();
                (wrapped, assigned, updated)
            };
            let wrapper = user[0].value.clone();
            do_update_wrapper_with(_interp, &wrapper, &wrapped, assigned.as_ref(), updated.as_ref())?;
            Ok(wrapper)
        }
    }

    /// CPython: functools.cached_property(func) — a plain Python class in
    /// CPython 3.12, so a real subclassable class here (issue #3816).
    /// Transforms a method into a property whose value is computed once
    /// per instance and stashed in the instance's `__dict__` so the
    /// next access bypasses the (non-data) descriptor.
    /// <https://docs.python.org/3/library/functools.html#functools.cached_property>
    class cached_property {
        fn __init__(args) -> Result<Value> {
            cached_property_init(_interp, args)
        }

        fn __set_name__(args) -> Result<Value> {
            cached_property_set_name(_interp, args)
        }

        fn __get__(args) -> Result<Value> {
            cached_property_get(_interp, args)
        }
    }

    /// CPython: functools.cache(user_function).
    /// Simple lightweight unbounded function cache — exactly equivalent to
    /// `lru_cache(maxsize=None)`.  Bare-callable form only (CPython's `cache`
    /// takes a single positional function and no configuration).
    /// <https://docs.python.org/3/library/functools.html#functools.cache>
    fn cache(args) -> Result<Value> {
        let (generation, args) = split_generation_arg(args, FN_NAME)?;
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.len() != 1 {
            return Err(PyError::named(
                "TypeError",
                format!("{FN_NAME}() takes exactly 1 argument ({} given)", args.len()),
            ));
        }
        let func = args[0].value.clone();
        // Unbounded memo == lru_cache with maxsize=None, typed=False.
        let (wrapper_class, cache_info_class) = lru_wrapper_classes(_interp, generation)?;
        make_updated_lru_wrapper(
            _interp,
            wrapper_class,
            cache_info_class,
            func,
            None,
            false,
            LruParams {
                maxsize: Value::none(),
                typed: Value::bool_(false),
            },
        )
    }

    /// CPython: functools.cmp_to_key(mycmp).
    /// Converts an old-style comparison function (`mycmp(a, b) -> int`, where
    /// the sign of the result orders `a` relative to `b`) into a key function
    /// for use with `sorted`, `min`, `max`, etc.  Returns a callable that wraps
    /// each value in a comparison object whose rich-comparison dunders call
    /// `mycmp` and test its result against zero.
    /// <https://docs.python.org/3/library/functools.html#functools.cmp_to_key>
    fn cmp_to_key(args) -> Result<Value> {
        let (generation, args) = split_generation_arg(args, FN_NAME)?;
        if args.len() != 1 || args[0].name.is_some() {
            // CPython's C `cmp_to_key` is `cmp_to_key(mycmp)` — a single
            // positional argument.
            return Err(PyError::named(
                "TypeError",
                format!("{FN_NAME} expected 1 argument, got {}", args.len()),
            ));
        }
        let mut attrs = InstanceAttrs::new();
        attrs.insert("_cmp", args[0].value.clone());
        attrs.insert(
            "_item_class",
            Value::py_class(generation_class(generation, "_cmp_key")?),
        );
        make_instance(generation, "_cmp_to_key", attrs)
    }

    /// The callable returned by `cmp_to_key(mycmp)`.  Calling it with a value
    /// `obj` produces a `_cmp_key` object that wraps `obj` together with the
    /// comparison function.
    class _cmp_to_key {
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            // Private constructor — `cmp_to_key()` seeds `_cmp` directly via
            // `make_instance`.  Reject user args so a stray
            // `_cmp_to_key(...)` call fails loudly.
            reject_extra_args(args, FN_NAME)
        }

        fn __call__(args) -> Result<Value> {
            let inst = expect_self(args, FN_NAME)?;
            let user = &args[1..];
            if user.len() != 1 || user[0].name.is_some() {
                return Err(PyError::named(
                    "TypeError",
                    format!("{FN_NAME} expected 1 argument, got {}", user.len()),
                ));
            }
            let (cmp, item_class) = {
                let borrow = inst.borrow();
                (
                    borrow
                        .attrs
                        .get("_cmp")
                        .cloned()
                        .ok_or_else(|| internal(FN_NAME))?,
                    borrow
                        .attrs
                        .get("_item_class")
                        .cloned()
                        .ok_or_else(|| internal(FN_NAME))?,
                )
            };
            let ValueKind::PyClass(item_class) = item_class.kind() else {
                return Err(internal(FN_NAME));
            };
            let mut attrs = InstanceAttrs::new();
            attrs.insert("obj", user[0].value.clone());
            attrs.insert("_cmp", cmp);
            Ok(make_instance_with_class(Rc::clone(item_class), attrs))
        }
    }

    /// The comparison wrapper produced by `cmp_to_key(mycmp)(obj)`.  Each rich
    /// comparison calls `mycmp(self.obj, other.obj)` and tests the sign of the
    /// result, mirroring CPython's `functools.K`.
    class _cmp_key {
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            reject_extra_args(args, FN_NAME)
        }

        fn __lt__(args) -> Result<Value> {
            cmp_key_compare(_interp, args, BinaryOp::Lt, FN_NAME)
        }

        fn __gt__(args) -> Result<Value> {
            cmp_key_compare(_interp, args, BinaryOp::Gt, FN_NAME)
        }

        fn __eq__(args) -> Result<Value> {
            cmp_key_compare(_interp, args, BinaryOp::Eq, FN_NAME)
        }

        fn __ne__(args) -> Result<Value> {
            cmp_key_compare(_interp, args, BinaryOp::Ne, FN_NAME)
        }

        fn __le__(args) -> Result<Value> {
            cmp_key_compare(_interp, args, BinaryOp::Le, FN_NAME)
        }

        fn __ge__(args) -> Result<Value> {
            cmp_key_compare(_interp, args, BinaryOp::Ge, FN_NAME)
        }
    }

    /// CPython: functools.singledispatch(func).
    /// Transforms `func` into a single-dispatch generic function: the
    /// implementation chosen at call time is selected by the type of the
    /// first positional argument.  The returned wrapper exposes
    /// `.register(cls[, func])` (also usable as `@wrapper.register` with a
    /// type-annotated first parameter, or `@wrapper.register(cls)`),
    /// `.dispatch(cls)`, and a read-only-ish `.registry` mapping.
    ///
    /// The implementation is pure Python (executed lazily in a private
    /// namespace, like the `CacheInfo` named-tuple and `total_ordering`'s
    /// derivations).  It mirrors CPython's structure for the common case
    /// of concrete-class dispatch via `cls.__mro__`; it does not implement
    /// ABC virtual-subclass resolution (`_compose_mro`).
    /// <https://docs.python.org/3/library/functools.html#functools.singledispatch>
    fn singledispatch(args) -> Result<Value> {
        let (generation, args) = split_generation_arg(args, FN_NAME)?;
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.len() != 1 {
            return Err(PyError::named(
                "TypeError",
                format!("{FN_NAME}() takes exactly 1 argument ({} given)", args.len()),
            ));
        }
        let func = args[0].value.clone();
        let factory = singledispatch_factory(_interp, generation)?;
        _interp.call_function_expanded(
            factory,
            &[ExpandedCallArg { name: None, value: func }],
        )
    }

    /// `functools._find_impl(cls, registry)`: best registered implementation for
    /// `cls`, composing its MRO with the registered ABCs.
    fn _find_impl(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        let [cls, registry] = args else {
            return Err(sd_arity_error(FN_NAME, 2, args.len()));
        };
        sd_find_impl(_interp, &cls.value, &registry.value)
    }

    /// `functools._compose_mro(cls, types)`.
    fn _compose_mro(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        let [cls, types] = args else {
            return Err(sd_arity_error(FN_NAME, 2, args.len()));
        };
        let types = sd_call_builtin(_interp, "list", std::slice::from_ref(&types.value))?;
        let types = sd_list_items(&types)?;
        Ok(Value::list(sd_compose_mro(_interp, &cls.value, types)?))
    }

    /// `functools._c3_mro(cls, abcs=None)`.
    fn _c3_mro(args) -> Result<Value> {
        let cls = args
            .iter()
            .find(|argument| argument.name.is_none())
            .ok_or_else(|| sd_arity_error(FN_NAME, 1, 0))?;
        let abcs = args
            .iter()
            .filter(|argument| argument.name.is_none())
            .nth(1)
            .or_else(|| args.iter().find(|argument| argument.name.as_deref() == Some("abcs")));
        let abcs = match abcs {
            Some(argument) if !argument.value.is_none() => {
                let listed = sd_call_builtin(_interp, "list", std::slice::from_ref(&argument.value))?;
                sd_list_items(&listed)?
            }
            _ => Vec::new(),
        };
        Ok(Value::list(sd_c3_mro(_interp, &cls.value, abcs)?))
    }

    /// `functools._c3_merge(sequences)`.
    fn _c3_merge(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        let [sequences] = args else {
            return Err(sd_arity_error(FN_NAME, 1, args.len()));
        };
        let outer = sd_call_builtin(_interp, "list", std::slice::from_ref(&sequences.value))?;
        let mut merged: Vec<Vec<Value>> = Vec::new();
        for sequence in sd_list_items(&outer)? {
            let listed = sd_call_builtin(_interp, "list", &[sequence])?;
            merged.push(sd_list_items(&listed)?);
        }
        Ok(Value::list(sd_c3_merge(merged)?))
    }

    /// CPython: functools.total_ordering(cls).
    /// Class decorator that fills in the missing rich-comparison methods given
    /// at least one of `__lt__` / `__le__` / `__gt__` / `__ge__`.  Raises
    /// `ValueError` if no ordering operation is defined.  The derived methods
    /// are compiled from the same formulas CPython uses (see
    /// `derivation_source`).
    /// <https://docs.python.org/3/library/functools.html#functools.total_ordering>
    fn total_ordering(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.len() != 1 {
            return Err(PyError::named(
                "TypeError",
                format!("{FN_NAME}() takes exactly 1 argument ({} given)", args.len()),
            ));
        }
        let cls_val = args[0].value.clone();
        let class = match cls_val.kind() {
            ValueKind::PyClass(c) => c,
            _ => {
                return Err(PyError::named(
                    "TypeError",
                    format!("{FN_NAME}() argument must be a class"),
                ));
            }
        };
        apply_total_ordering(_interp, class)?;
        Ok(cls_val)
    }
}

// Non-macro responsibilities are kept in focused implementation fragments.
include!("functools/common.inc.rs");
include!("functools/class_registry.inc.rs");
include!("functools/partial.inc.rs");
include!("functools/singledispatch_mro.inc.rs");
include!("functools/lru_key.inc.rs");
include!("functools/lru_links.inc.rs");
include!("functools/lru_cache.inc.rs");
include!("functools/dynamic_factories.inc.rs");
include!("functools/wrapper_metadata.inc.rs");
include!("functools/cmp_to_key.inc.rs");
include!("functools/total_ordering.inc.rs");
include!("functools/cached_property.inc.rs");
