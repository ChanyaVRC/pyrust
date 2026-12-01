// Direct subscript fast-path policy and execution for `collections.defaultdict`
// (#3633).
//
// `builtin_methods` owns exact built-in method-name recognition and direct
// canonical-factory construction; `fast_path` stores only the class-stamped
// cache entry and calls back here on a validated hit.

/// Whether `class` is a canonical `collections.defaultdict` (or subclass) whose
/// `__getitem__`, `__missing__`, and `__setitem__` all resolve to the canonical
/// native `defaultdict` implementations.
pub(crate) fn is_unoverridden_defaultdict_getitem_class(class: &Rc<RefCell<PyClass>>) -> bool {
    if !crate::interpreter::is_canonical_defaultdict_class_or_subclass(class) {
        return false;
    }
    matches!(
        lookup_class_attr(class, "__getitem__")
            .as_ref()
            .map(Value::kind),
        Some(ValueKind::BuiltinFunction(
            "collections.defaultdict.__getitem__"
        ))
    ) && matches!(
        lookup_class_attr(class, "__missing__")
            .as_ref()
            .map(Value::kind),
        Some(ValueKind::BuiltinFunction(
            "collections.defaultdict.__missing__"
        ))
    ) && matches!(
        lookup_class_attr(class, "__setitem__")
            .as_ref()
            .map(Value::kind),
        Some(ValueKind::BuiltinFunction(
            "collections.defaultdict.__setitem__"
        ))
    )
}

/// Whether `class` is a canonical `collections.defaultdict` (or subclass) whose
/// `__setitem__` resolves to the canonical native implementation.
pub(crate) fn is_unoverridden_defaultdict_setitem_class(class: &Rc<RefCell<PyClass>>) -> bool {
    if !crate::interpreter::is_canonical_defaultdict_class_or_subclass(class) {
        return false;
    }
    matches!(
        lookup_class_attr(class, "__setitem__")
            .as_ref()
            .map(Value::kind),
        Some(ValueKind::BuiltinFunction(
            "collections.defaultdict.__setitem__"
        ))
    )
}

/// Construct the zero-argument default value directly when `factory` is an
/// exact immutable canonical primitive class (`list`, `int`, `set`, `dict`,
/// `float`, `bool`, `str`, `tuple`), bypassing generic callable dispatch.
///
/// Subclasses of these primitives have `canonical_tag == None` and return
/// `None` so full constructor dispatch runs.
#[inline]
pub(crate) fn try_construct_canonical_default_factory(factory: &Value) -> Option<Value> {
    let ValueKind::PyClass(cls) = factory.kind() else {
        return None;
    };
    match cls.borrow().canonical_tag {
        Some(pyrust_core::CanonicalClassTag::List) => Some(Value::list(Vec::new())),
        Some(pyrust_core::CanonicalClassTag::Int) => Some(Value::int(0)),
        Some(pyrust_core::CanonicalClassTag::Set) => Some(Value::set(PySet::default())),
        Some(pyrust_core::CanonicalClassTag::Dict) => Some(Value::dict(PyDict::default())),
        Some(pyrust_core::CanonicalClassTag::Float) => Some(Value::float(0.0)),
        Some(pyrust_core::CanonicalClassTag::Bool) => Some(Value::bool_(false)),
        Some(pyrust_core::CanonicalClassTag::Str) => Some(Value::string(String::new())),
        Some(pyrust_core::CanonicalClassTag::Tuple) => Some(Value::tuple(Vec::new())),
        _ => None,
    }
}

/// Recover or lazily initialize the live backing dict for a `defaultdict`
/// instance on the slow path (mirroring `collections::backing::collection_backing`).
fn ensure_defaultdict_backing(inst_rc: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Value> {
    {
        let borrow = inst_rc.borrow();
        match borrow.attrs.builtin_data() {
            Some(v) if v.is_dict() => return Ok(v.clone()),
            Some(_) => {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "{fn_name}: defaultdict backing store has been overwritten with a non-dict; \
                         don't assign to internal attributes"
                    ),
                ));
            }
            None => {}
        }
    }
    let backing = Value::dict(PyDict::default());
    inst_rc.borrow_mut().attrs.set_builtin_data(backing.clone());
    Ok(backing)
}

impl Interpreter {
    /// Fast `GetItem` for a cache-validated `collections.defaultdict` receiver
    /// whose `__getitem__`, `__missing__`, and `__setitem__` are the canonical
    /// native implementations (#3633).
    #[inline]
    pub(crate) fn exec_defaultdict_getitem(
        &mut self,
        receiver: &Value,
        key: &Value,
    ) -> Result<Value> {
        let Some(inst_rc) = receiver.as_some().and_then(Value::as_py_instance_rc) else {
            return Err(PyError::runtime(
                "internal: defaultdict fast GetItem expects PyInstance".to_string(),
            ));
        };
        if let Some(probe) = pyrust_core::ValueKeyRef::try_new(key) {
            let mut custom_miss: Option<(Value, Value)> = None;
            {
                let inst = inst_rc.borrow();
                if let Some(backing) = inst.attrs.builtin_data()
                    && backing.is_dict()
                {
                    let dict = backing
                        .as_dict()
                        .expect("backing.is_dict() guarantees as_dict() succeeds");
                    if !dict.may_have_dynamic_key() {
                        if let Some((_, _, value)) = dict.get_full(&probe) {
                            return Ok(value.clone());
                        }
                        drop(dict);
                        match inst.attrs.get_slot("default_factory") {
                            None => return Err(PyError::key_error(key.clone())),
                            Some(factory) if factory.is_none() => {
                                return Err(PyError::key_error(key.clone()));
                            }
                            Some(factory) => {
                                if let Some(new_val) =
                                    try_construct_canonical_default_factory(factory)
                                {
                                    let py_key = key.to_key().expect(
                                        "ValueKeyRef::try_new guarantees Value::to_key succeeds",
                                    );
                                    backing.dict_insert(py_key, new_val.clone())?;
                                    return Ok(new_val);
                                }
                                custom_miss = Some((backing.clone(), factory.clone()));
                            }
                        }
                    } else if !matches!(
                        key.kind(),
                        ValueKind::Tuple(_) | ValueKind::BuiltinObject { .. }
                    ) && !dict.may_have_object_key()
                        && let Some((_, _, value)) = dict.get_full(&probe)
                    {
                        return Ok(value.clone());
                    }
                }
            }
            if let Some((backing, factory)) = custom_miss {
                return self.exec_defaultdict_custom_factory_miss(backing, factory, key.clone());
            }
        }
        self.exec_defaultdict_getitem_slow(Rc::clone(inst_rc), key.clone())
    }

    #[cold]
    #[inline(never)]
    fn exec_defaultdict_custom_factory_miss(
        &mut self,
        backing: Value,
        factory: Value,
        key: Value,
    ) -> Result<Value> {
        let new_val = self.call_function_expanded(factory, &[])?;
        self.dict_set_value(&backing, key, new_val.clone())?;
        Ok(new_val)
    }

    #[cold]
    #[inline(never)]
    fn exec_defaultdict_getitem_slow(
        &mut self,
        inst_rc: Rc<RefCell<PyInstance>>,
        key: Value,
    ) -> Result<Value> {
        let backing = ensure_defaultdict_backing(&inst_rc, "collections.defaultdict.__getitem__")?;
        if let Some((_, value)) = self.dict_lookup_value(&backing, &key)? {
            return Ok(value);
        }
        let factory = inst_rc
            .borrow()
            .attrs
            .get_slot("default_factory")
            .cloned()
            .unwrap_or_else(Value::none);
        if factory.is_none() {
            return Err(PyError::key_error(key));
        }
        if let Some(new_val) = try_construct_canonical_default_factory(&factory) {
            self.dict_set_value(&backing, key, new_val.clone())?;
            return Ok(new_val);
        }
        self.exec_defaultdict_custom_factory_miss(backing, factory, key)
    }

    /// Fast `SetItem` for a cache-validated `collections.defaultdict` receiver
    /// whose `__setitem__` is the canonical native implementation (#3633).
    #[inline]
    pub(crate) fn exec_defaultdict_setitem(
        &mut self,
        receiver: &Value,
        key: Value,
        value: Value,
    ) -> Result<()> {
        let Some(inst_rc) = receiver.as_some().and_then(Value::as_py_instance_rc) else {
            return Err(PyError::runtime(
                "internal: defaultdict fast SetItem expects PyInstance".to_string(),
            ));
        };
        if let Some(probe) = pyrust_core::ValueKeyRef::try_new(&key) {
            let inst = inst_rc.borrow();
            if let Some(backing) = inst.attrs.builtin_data()
                && backing.is_dict()
            {
                let may_have_dynamic = backing
                    .dict_with(|dict| dict.may_have_dynamic_key())
                    .unwrap_or(true);
                if !may_have_dynamic {
                    if let Some(i) = key.as_int() {
                        backing.dict_insert(PyKey::Int(i), value)?;
                        return Ok(());
                    }
                    let needs_alloc_or_rc = matches!(
                        key.kind(),
                        ValueKind::Str(_)
                            | ValueKind::BigInt(_)
                            | ValueKind::Bytes(_)
                            | ValueKind::Tuple(_)
                            | ValueKind::BuiltinObject { .. }
                    );
                    if needs_alloc_or_rc {
                        let key_is_str = key.is_str();
                        let str_name = key.as_str();
                        match backing.dict_replace_existing(&probe, key_is_str, str_name, value)? {
                            Ok(_old) => return Ok(()),
                            Err(value) => {
                                let py_key = key.to_key().expect(
                                    "ValueKeyRef::try_new guarantees Value::to_key succeeds",
                                );
                                backing.dict_insert(py_key, value)?;
                                return Ok(());
                            }
                        }
                    }
                    let py_key = key
                        .to_key()
                        .expect("ValueKeyRef::try_new guarantees Value::to_key succeeds");
                    backing.dict_insert(py_key, value)?;
                    return Ok(());
                }
            }
        }
        self.exec_defaultdict_setitem_slow(Rc::clone(inst_rc), key, value)
    }

    #[cold]
    #[inline(never)]
    fn exec_defaultdict_setitem_slow(
        &mut self,
        inst_rc: Rc<RefCell<PyInstance>>,
        key: Value,
        value: Value,
    ) -> Result<()> {
        let backing = ensure_defaultdict_backing(&inst_rc, "collections.defaultdict.__setitem__")?;
        self.dict_set_value(&backing, key, value)
    }
}
