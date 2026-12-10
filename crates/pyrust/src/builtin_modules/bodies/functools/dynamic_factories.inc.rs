// Per-import CacheInfo, singledispatch, singledispatchmethod, and partialmethod support.

fn build_cache_info_class(interp: &mut Interpreter) -> Result<Value> {
    let namespace = Value::dict(PyDict::default());
    interp.exec_source(CACHE_INFO_SOURCE, Some(namespace.clone()), None)?;
    let class = namespace
        .as_dict()
        .and_then(|dict| dict.get(&PyKey::str_from("CacheInfo")).cloned())
        .ok_or_else(|| internal("cache_info"))?;
    if let ValueKind::PyClass(class_ref) = class.kind() {
        class_ref
            .borrow_mut()
            .attrs
            .insert("__module__".to_string(), Value::string("functools"));
    }
    Ok(class)
}

const CACHE_INFO_SOURCE: &str = "\
class CacheInfo(tuple):
    __slots__ = ()
    _fields = ('hits', 'misses', 'maxsize', 'currsize')
    def __new__(cls, hits, misses, maxsize, currsize):
        return tuple.__new__(cls, (hits, misses, maxsize, currsize))
    @classmethod
    def _make(cls, iterable):
        return cls(*iterable)
    def _asdict(self):
        return {f: self[i] for i, f in enumerate(self._fields)}
    def _replace(self, **kwds):
        vals = list(self)
        for i, f in enumerate(self._fields):
            if f in kwds:
                vals[i] = kwds.pop(f)
        if kwds:
            raise ValueError(f'Got unexpected field names: {list(kwds)!r}')
        return self.__class__(*vals)
    @property
    def hits(self):
        return self[0]
    @property
    def misses(self):
        return self[1]
    @property
    def maxsize(self):
        return self[2]
    @property
    def currsize(self):
        return self[3]
    def __repr__(self):
        return f'CacheInfo(hits={self[0]}, misses={self[1]}, maxsize={self[2]}, currsize={self[3]})'
";

fn build_singledispatch_factory(interp: &mut Interpreter, update_wrapper: Value) -> Result<Value> {
    let namespace = Value::dict(PyDict::default());
    namespace.dict_insert(PyKey::str_from("_update_wrapper"), update_wrapper)?;
    namespace.dict_insert(
        PyKey::str_from("_find_impl"),
        Value::builtin_function("functools._find_impl"),
    )?;
    interp.exec_source(SINGLEDISPATCH_SOURCE, Some(namespace.clone()), None)?;
    namespace
        .as_dict()
        .and_then(|dict| dict.get(&PyKey::str_from("singledispatch")).cloned())
        .ok_or_else(|| internal("singledispatch"))
}

fn build_descriptor_helpers(
    interp: &mut Interpreter,
    partial: Value,
    singledispatch: Value,
    update_wrapper: Value,
) -> Result<(Value, Value)> {
    let namespace = Value::dict(PyDict::default());
    namespace.dict_insert(PyKey::str_from("partial"), partial)?;
    namespace.dict_insert(PyKey::str_from("singledispatch"), singledispatch)?;
    namespace.dict_insert(PyKey::str_from("update_wrapper"), update_wrapper)?;
    interp.exec_source(DESCRIPTOR_HELPERS_SOURCE, Some(namespace.clone()), None)?;
    let dict = namespace.as_dict().ok_or_else(|| internal("functools"))?;
    let sdm = dict
        .get(&PyKey::str_from("singledispatchmethod"))
        .cloned()
        .ok_or_else(|| internal("singledispatchmethod"))?;
    let pm = dict
        .get(&PyKey::str_from("partialmethod"))
        .cloned()
        .ok_or_else(|| internal("partialmethod"))?;
    for val in [&sdm, &pm] {
        if let ValueKind::PyClass(class_ref) = val.kind() {
            class_ref
                .borrow_mut()
                .attrs
                .insert("__module__".to_string(), Value::string("functools"));
        }
    }
    Ok((sdm, pm))
}

/// Resolve the pure-Python factory owned by one import generation.
///
/// `update_wrapper` is a real module global in CPython, so recompile only when
/// that attribute's identity changes. The cache is held by the generation
/// context rather than a thread-global singleton.
fn singledispatch_factory(interp: &mut Interpreter, generation: &Value) -> Result<Value> {
    let update_wrapper = generation_member(generation, "update_wrapper")?;
    let state = generation_state(generation)?;
    {
        let borrow = state.borrow();
        let generation = borrow
            .downcast_ref::<FunctoolsGeneration>()
            .ok_or_else(|| internal("singledispatch"))?;
        if let Some((cached_update_wrapper, factory)) = &generation.singledispatch_factory
            && cached_update_wrapper == &update_wrapper
        {
            return Ok(factory.clone());
        }
    }

    let factory = build_singledispatch_factory(interp, update_wrapper.clone())?;
    let mut borrow = state.borrow_mut();
    let generation = borrow
        .downcast_mut::<FunctoolsGeneration>()
        .ok_or_else(|| internal("singledispatch"))?;
    generation.singledispatch_factory = Some((update_wrapper, factory.clone()));
    Ok(factory)
}

/// Pure-Python `singledispatch` registry/dispatch glue, a line-for-line port of
/// CPython 3.12.3's `functools.singledispatch`. The class resolution itself
/// (`_find_impl` / `_compose_mro` / `_c3_mro`) is native Rust, see
/// `singledispatch_mro.inc.rs`.
const SINGLEDISPATCH_SOURCE: &str = "\
import types, weakref
from abc import get_cache_token

def singledispatch(func):
    registry = {}
    dispatch_cache = weakref.WeakKeyDictionary()
    cache_token = None

    def dispatch(cls):
        nonlocal cache_token
        if cache_token is not None:
            current_token = get_cache_token()
            if cache_token != current_token:
                dispatch_cache.clear()
                cache_token = current_token
        try:
            impl = dispatch_cache[cls]
        except KeyError:
            try:
                impl = registry[cls]
            except KeyError:
                impl = _find_impl(cls, registry)
            dispatch_cache[cls] = impl
        return impl

    def _is_union_type(cls):
        from typing import get_origin, Union
        return get_origin(cls) in {Union, types.UnionType}

    def _is_valid_dispatch_type(cls):
        if isinstance(cls, type):
            return True
        from typing import get_args
        return (_is_union_type(cls) and
                all(isinstance(arg, type) for arg in get_args(cls)))

    def register(cls, func=None):
        nonlocal cache_token
        if _is_valid_dispatch_type(cls):
            if func is None:
                return lambda f: register(cls, f)
        else:
            if func is not None:
                raise TypeError(
                    f'Invalid first argument to `register()`. '
                    f'{cls!r} is not a class or union type.'
                )
            ann = getattr(cls, '__annotations__', {})
            if not ann:
                raise TypeError(
                    f'Invalid first argument to `register()`: {cls!r}. '
                    f'Use either `@register(some_class)` or plain `@register` '
                    f'on an annotated function.'
                )
            func = cls

            from typing import get_type_hints
            argname, cls = next(iter(get_type_hints(func).items()))
            if not _is_valid_dispatch_type(cls):
                if _is_union_type(cls):
                    raise TypeError(
                        f'Invalid annotation for {argname!r}. '
                        f'{cls!r} not all arguments are classes.'
                    )
                else:
                    raise TypeError(
                        f'Invalid annotation for {argname!r}. '
                        f'{cls!r} is not a class.'
                    )

        if _is_union_type(cls):
            from typing import get_args

            for arg in get_args(cls):
                registry[arg] = func
        else:
            registry[cls] = func
        if cache_token is None and hasattr(cls, '__abstractmethods__'):
            cache_token = get_cache_token()
        dispatch_cache.clear()
        return func

    def wrapper(*args, **kw):
        if not args:
            raise TypeError(f'{funcname} requires at least '
                            '1 positional argument')

        return dispatch(args[0].__class__)(*args, **kw)

    funcname = getattr(func, '__name__', 'singledispatch function')
    registry[object] = func
    wrapper.register = register
    wrapper.dispatch = dispatch
    wrapper.registry = types.MappingProxyType(registry)
    wrapper._clear_cache = dispatch_cache.clear
    _update_wrapper(wrapper, func)
    return wrapper
";

const DESCRIPTOR_HELPERS_SOURCE: &str = "\
import types as _types

def _bind_descriptor(func, obj, cls):
    get = getattr(func, '__get__', None)
    if get is not None:
        return get(obj, cls)
    if isinstance(func, _types.FunctionType) and obj is not None:
        return partial(func, obj)
    return func

class singledispatchmethod:
    '''Single-dispatch generic method descriptor.

    Supports wrapping existing descriptors and handles non-descriptor
    callables as instance methods.
    '''

    def __init__(self, func):
        if not callable(func) and not hasattr(func, '__get__'):
            raise TypeError(f'{func!r} is not callable or a descriptor')
        self.dispatcher = singledispatch(func)
        self.func = func

    def register(self, cls, method=None):
        '''generic_method.register(cls, func) -> func

        Registers a new implementation for the given *cls* on a *generic_method*.
        '''
        return self.dispatcher.register(cls, func=method)

    def __get__(self, obj, cls=None):
        def _method(*args, **kwargs):
            method = self.dispatcher.dispatch(args[0].__class__)
            bound = _bind_descriptor(method, obj, cls)
            return bound(*args, **kwargs)

        _method.__isabstractmethod__ = self.__isabstractmethod__
        _method.register = self.register
        update_wrapper(_method, self.func)
        return _method

    @property
    def __isabstractmethod__(self):
        return getattr(self.func, '__isabstractmethod__', False)


class partialmethod:
    '''Method descriptor with partial application of the given arguments
    and keywords.

    Supports wrapping existing descriptors and handles non-descriptor
    callables as instance methods.
    '''

    def __init__(self, func, /, *args, **keywords):
        if not callable(func) and not hasattr(func, '__get__'):
            raise TypeError('the first argument must be callable')
        if isinstance(func, partialmethod):
            self.func = func.func
            self.args = func.args + args
            self.keywords = {**func.keywords, **keywords}
        else:
            self.func = func
            self.args = args
            self.keywords = keywords

    def __repr__(self):
        args = ', '.join(map(repr, self.args))
        keywords = ', '.join(f'{k}={v!r}' for k, v in self.keywords.items())
        format_string = '{module}.{cls}({func}, {args}, {keywords})'
        return format_string.format(
            module=self.__class__.__module__,
            cls=self.__class__.__qualname__,
            func=self.func,
            args=args,
            keywords=keywords,
        )

    def _make_unbound_method(self):
        def _method(cls_or_self, /, *args, **keywords):
            call_keywords = {**self.keywords, **keywords}
            return self.func(cls_or_self, *self.args, *args, **call_keywords)
        _method.__isabstractmethod__ = self.__isabstractmethod__
        _method._partialmethod = self
        return _method

    def __get__(self, obj, cls=None):
        get = getattr(self.func, '__get__', None)
        if get is not None:
            new_func = get(obj, cls)
            if new_func is not self.func:
                result = partial(new_func, *self.args, **self.keywords)
                try:
                    result.__self__ = new_func.__self__
                except AttributeError:
                    pass
                return result
        if isinstance(self.func, _types.FunctionType) and obj is not None:
            result = partial(self.func, obj, *self.args, **self.keywords)
            result.__self__ = obj
            return result
        unbound = self._make_unbound_method()
        if obj is not None:
            return partial(unbound, obj)
        return unbound

    @property
    def __isabstractmethod__(self):
        return getattr(self.func, '__isabstractmethod__', False)

    __class_getitem__ = classmethod(_types.GenericAlias)
";
