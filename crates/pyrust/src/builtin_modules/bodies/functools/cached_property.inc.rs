// `functools.cached_property` (issue #3816).
//
// CPython 3.12 defines `cached_property` as a plain Python class, so it is a
// real, subclassable class here too: instances are ordinary `PyInstance`s
// whose `func`, `attrname` and `__doc__` live in the instance `__dict__`.
// It is a non-data descriptor (no `__set__`), so once `__get__` cached a value
// in the owner instance's `__dict__`, later reads never reach the descriptor.

/// Bind the arguments of a Python-level method `qualname(self, *params)`,
/// worded like CPython's own argument errors.  `args` includes the receiver;
/// `params` excludes it; the first `required` params have no default.
fn bind_python_method_args(
    args: &[ExpandedCallArg],
    qualname: &str,
    params: &[&str],
    required: usize,
) -> Result<Vec<Option<Value>>> {
    let mut bound: Vec<Option<Value>> = vec![None; params.len()];
    let positional: Vec<&Value> = args
        .iter()
        .filter(|arg| arg.name.is_none())
        .map(|arg| &arg.value)
        .collect();
    // The receiver is always the first positional argument.
    let given = positional.len().saturating_sub(1);
    if given > params.len() {
        let total = params.len() + 1;
        let takes = if required == params.len() {
            format!("{total} positional arguments")
        } else {
            format!("from {} to {total} positional arguments", required + 1)
        };
        return Err(PyError::named(
            "TypeError",
            format!(
                "{qualname}() takes {takes} but {} were given",
                positional.len()
            ),
        ));
    }
    for (slot, value) in bound.iter_mut().zip(positional.iter().skip(1)) {
        *slot = Some((*value).clone());
    }
    for arg in args.iter().filter(|arg| arg.name.is_some()) {
        let name = arg.name.as_deref().unwrap_or_default();
        let Some(index) = params.iter().position(|param| *param == name) else {
            return Err(PyError::named(
                "TypeError",
                format!("{qualname}() got an unexpected keyword argument '{name}'"),
            ));
        };
        if bound[index].is_some() {
            return Err(PyError::named(
                "TypeError",
                format!("{qualname}() got multiple values for argument '{name}'"),
            ));
        }
        bound[index] = Some(arg.value.clone());
    }
    let missing: Vec<String> = params[..required]
        .iter()
        .zip(&bound)
        .filter(|(_, value)| value.is_none())
        .map(|(param, _)| format!("'{param}'"))
        .collect();
    if !missing.is_empty() {
        let names = match missing.as_slice() {
            [only] => only.clone(),
            [head @ .., last] => format!("{} and {last}", head.join(", ")),
            [] => String::new(),
        };
        let plural = if missing.len() == 1 { "" } else { "s" };
        return Err(PyError::named(
            "TypeError",
            format!(
                "{qualname}() missing {} required positional argument{plural}: {names}",
                missing.len()
            ),
        ));
    }
    Ok(bound)
}

/// The receiver of a `cached_property` method.
fn cached_property_receiver(args: &[ExpandedCallArg], qualname: &str) -> Result<Value> {
    args.first()
        .filter(|arg| arg.name.is_none())
        .map(|arg| arg.value.clone())
        .ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!("{qualname}() missing 1 required positional argument: 'self'"),
            )
        })
}

/// `cached_property.__init__(self, func)`.
fn cached_property_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const QUALNAME: &str = "cached_property.__init__";
    let receiver = cached_property_receiver(args, QUALNAME)?;
    let bound = bind_python_method_args(args, QUALNAME, &["func"], 1)?;
    let func = bound[0].clone().unwrap_or_else(Value::none);
    interp.assign_attr(receiver.clone(), "func", func.clone())?;
    interp.assign_attr(receiver.clone(), "attrname", Value::none())?;
    // Every CPython object has a `__doc__`; a pyrust native callable that
    // does not expose one reads as `None`.
    let doc = match interp.get_attr(&func, "__doc__") {
        Ok(doc) => doc,
        Err(error) if error.class_name_is("AttributeError") => Value::none(),
        Err(error) => return Err(error),
    };
    interp.assign_attr(receiver, "__doc__", doc)?;
    Ok(Value::none())
}

/// `cached_property.__set_name__(self, owner, name)`.
fn cached_property_set_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const QUALNAME: &str = "cached_property.__set_name__";
    let receiver = cached_property_receiver(args, QUALNAME)?;
    let bound = bind_python_method_args(args, QUALNAME, &["owner", "name"], 2)?;
    let name = bound[1].clone().unwrap_or_else(Value::none);
    let current = interp.get_attr(&receiver, "attrname")?;
    if current.is_none() {
        interp.assign_attr(receiver, "attrname", name)?;
        return Ok(Value::none());
    }
    let differs = interp.eval_binary(name.clone(), BinaryOp::Ne, current.clone())?;
    if interp.truthy_value(&differs)? {
        let current_repr = crate::interpreter::render_value_repr(interp, &current)?;
        let name_repr = crate::interpreter::render_value_repr(interp, &name)?;
        return Err(PyError::named(
            "TypeError",
            format!(
                "Cannot assign the same cached_property to two different names ({current_repr} and {name_repr})."
            ),
        ));
    }
    Ok(Value::none())
}

// `gil_local!` justification:
// (a) Why: every first access of a `cached_property` asks whether its class
//     reads `attrname` / `func` plainly; one stamped answer skips two MRO
//     walks.  The weak handle never keeps a class alive.
// (b) Isolation: each interpreter thread keeps its own entry, and an entry
//     whose class or `(mutation_version, class epoch)` stamp differs is
//     simply recomputed.
pyrust_core::gil_local! {
    static PLAIN_FIELDS_CLASS: RefCell<Option<PlainFieldsClass>> = RefCell::new(None);
}

/// The class last found to read `attrname` / `func` plainly, with its stamp.
type PlainFieldsClass = (Weak<RefCell<PyClass>>, u64, u64);

/// A `cached_property` whose `attrname` / `func` reads are plain reads of its
/// own instance `__dict__`: its class defines neither name and no custom
/// `__getattribute__`, so `object.__getattribute__` resolves both to the
/// `__dict__` entries.
///
/// `__get__` can run Python code between reads (`func` itself, or an owner's
/// `__getattribute__`), so the answer is held under the class's
/// `(mutation_version, class epoch)` stamp and rechecked before every read.
/// The last class found plain is remembered under the same stamp, so repeated
/// first accesses skip the two MRO walks.
struct PlainFields {
    object: Rc<RefCell<PyInstance>>,
    class: Rc<RefCell<PyClass>>,
    stamp: (u64, u64),
}

impl PlainFields {
    fn of(receiver: &Value) -> Option<Self> {
        let ValueKind::PyInstance(object) = receiver.kind() else {
            return None;
        };
        let class = Rc::clone(&object.borrow().class);
        let stamp = pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())?;
        let remembered = PLAIN_FIELDS_CLASS.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|(known, version, epoch)| {
                    known.as_ptr() == Rc::as_ptr(&class) && (*version, *epoch) == stamp
                })
        });
        if !remembered {
            // The walks run no Python code, so `stamp` still describes them.
            let plain = !crate::interpreter::class_has_custom_getattribute(&class)
                && lookup_class_attr(&class, "attrname").is_none()
                && lookup_class_attr(&class, "func").is_none();
            if !plain {
                return None;
            }
            PLAIN_FIELDS_CLASS.with(|slot| {
                *slot.borrow_mut() = Some((Rc::downgrade(&class), stamp.0, stamp.1));
            });
        }
        Some(Self {
            object: Rc::clone(object),
            class,
            stamp,
        })
    }

    /// The `__dict__` entry `name`, while the classification still holds.
    fn read(&self, name: &str) -> Option<Value> {
        let version = self.class.borrow().mutation_version.get();
        if !pyrust_core::class_cache_stamp_matches(version, self.stamp.0, self.stamp.1) {
            return None;
        }
        self.object.borrow().attrs.get_cloned(name)
    }
}

/// `receiver.<name>` for a field that `__init__` / `__set_name__` keep in the
/// instance `__dict__` (`func`, `attrname`); see [`PlainFields`].
fn cached_property_field(
    interp: &mut Interpreter,
    receiver: &Value,
    plain: Option<&PlainFields>,
    name: &str,
) -> Result<Value> {
    if let Some(value) = plain.and_then(|plain| plain.read(name)) {
        return Ok(value);
    }
    interp.get_attr(receiver, name)
}

/// The `(self, instance)` arguments of `cached_property.__get__(self,
/// instance, owner=None)`.  The all-positional shape the descriptor protocol
/// passes skips the general binder.
fn cached_property_get_args(args: &[ExpandedCallArg]) -> Result<(Value, Value)> {
    const QUALNAME: &str = "cached_property.__get__";
    if let [receiver, instance] | [receiver, instance, _] = args
        && args.iter().all(|arg| arg.name.is_none())
    {
        return Ok((receiver.value.clone(), instance.value.clone()));
    }
    let receiver = cached_property_receiver(args, QUALNAME)?;
    let bound = bind_python_method_args(args, QUALNAME, &["instance", "owner"], 1)?;
    Ok((receiver, bound[0].clone().unwrap_or_else(Value::none)))
}

/// Where `cached_property.__get__` caches: the value of `instance.__dict__`.
enum CachedPropertyStore {
    /// A plain instance's own attribute storage: its `__dict__` was never
    /// replaced and its class does not intercept attribute reads, so reading
    /// and writing the store runs no Python code.
    Own(Rc<RefCell<PyInstance>>),
    /// Any other `__dict__` object, driven through `get` / `__setitem__`.
    Mapping(Value),
}

/// `instance` when `instance.__dict__` is its own attribute storage.
fn cached_property_own_store(instance: &Value) -> Option<Rc<RefCell<PyInstance>>> {
    let ValueKind::PyInstance(holder) = instance.kind() else {
        return None;
    };
    let object = holder.borrow();
    (object.attrs.dict_ref().is_none()
        && !crate::interpreter::class_suppresses_instance_dict(&object.class)
        && !crate::interpreter::class_has_custom_getattribute(&object.class))
    .then(|| Rc::clone(holder))
}

/// Call `callable(*args)` positionally.
fn cached_property_call<const N: usize>(
    interp: &mut Interpreter,
    callable: Value,
    args: [&Value; N],
) -> Result<Value> {
    let args = args.map(|value| ExpandedCallArg {
        name: None,
        value: value.clone(),
    });
    interp.call_function_expanded(callable, &args)
}

/// `type(instance).__name__!r`, for the caching errors.
fn cached_property_type_repr(interp: &mut Interpreter, instance: &Value) -> Result<String> {
    let type_name = crate::interpreter::value_type_name_str(instance).to_string();
    crate::interpreter::render_value_repr(interp, &Value::string(type_name))
}

/// `cached_property.__get__(self, instance, owner=None)`.
///
/// This follows CPython 3.12's Python source read for read: `self.attrname`
/// is looked up for the `None` check, for `cache.get` and again for the
/// store (and for each error message), and `self.func` once on a miss.
fn cached_property_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, instance) = cached_property_get_args(args)?;
    if instance.is_none() {
        return Ok(receiver);
    }
    let plain = PlainFields::of(&receiver);
    let plain = plain.as_ref();
    if cached_property_field(interp, &receiver, plain, "attrname")?.is_none() {
        return Err(PyError::named(
            "TypeError",
            "Cannot use cached_property instance without calling __set_name__ on it.",
        ));
    }
    // `cache = instance.__dict__`
    let store = match cached_property_own_store(&instance) {
        Some(holder) => CachedPropertyStore::Own(holder),
        None => match interp.get_attr(&instance, "__dict__") {
            Ok(cache) => CachedPropertyStore::Mapping(cache),
            Err(error) if error.class_name_is("AttributeError") => {
                let type_repr = cached_property_type_repr(interp, &instance)?;
                let attrname = cached_property_field(interp, &receiver, plain, "attrname")?;
                let attr_repr = crate::interpreter::render_value_repr(interp, &attrname)?;
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "No '__dict__' attribute on {type_repr} instance to cache {attr_repr} property."
                    ),
                ));
            }
            Err(error) => return Err(error),
        },
    };
    // `val = cache.get(self.attrname, _NOT_FOUND)`
    let attrname = cached_property_field(interp, &receiver, plain, "attrname")?;
    let cached = match &store {
        // The own storage only ever holds `str` keys.
        CachedPropertyStore::Own(holder) => attrname
            .as_str()
            .and_then(|key| holder.borrow().attrs.get_cloned(key)),
        CachedPropertyStore::Mapping(cache) => {
            let not_found = Value::py_instance(Rc::new(RefCell::new(PyInstance {
                class: object_class_singleton(),
                attrs: InstanceAttrs::new(),
            })));
            let getter = interp.get_attr(cache, "get")?;
            let value = cached_property_call(interp, getter, [&attrname, &not_found])?;
            (!crate::interpreter::values_are_identical(&value, &not_found)).then_some(value)
        }
    };
    if let Some(cached) = cached {
        return Ok(cached);
    }
    // `val = self.func(instance)`
    let func = cached_property_field(interp, &receiver, plain, "func")?;
    let value = cached_property_call(interp, func, [&instance])?;
    // `cache[self.attrname] = val`
    let attrname = cached_property_field(interp, &receiver, plain, "attrname")?;
    let cache = match store {
        CachedPropertyStore::Own(holder) => {
            if let Some(key) = attrname.as_str() {
                holder.borrow_mut().attrs.insert(key, value.clone());
                return Ok(value);
            }
            // A non-`str` name goes through the `__dict__` mapping itself.
            interp.get_attr(&instance, "__dict__")?
        }
        CachedPropertyStore::Mapping(cache) => cache,
    };
    let setter = interp.get_attr(&cache, "__setitem__")?;
    match cached_property_call(interp, setter, [&attrname, &value]) {
        Ok(_) => Ok(value),
        Err(error) if error.class_name_is("TypeError") => {
            let type_repr = cached_property_type_repr(interp, &instance)?;
            let attrname = cached_property_field(interp, &receiver, plain, "attrname")?;
            let attr_repr = crate::interpreter::render_value_repr(interp, &attrname)?;
            Err(PyError::named(
                "TypeError",
                format!(
                    "The '__dict__' attribute on {type_repr} instance does not support item assignment for caching {attr_repr} property."
                ),
            ))
        }
        Err(error) => Err(error),
    }
}
