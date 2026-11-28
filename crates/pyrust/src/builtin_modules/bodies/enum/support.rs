// Small Python-protocol helpers shared by the native `enum` port.  Each helper
// performs exactly the Python operation it is named after, so subclass
// overrides and user dunders behave as they do under CPython's `Lib/enum.py`.

type ClassRc = Rc<RefCell<PyClass>>;

#[inline]
fn pos(value: Value) -> ExpandedCallArg {
    ExpandedCallArg { name: None, value }
}

#[inline]
fn kw(name: &str, value: Value) -> ExpandedCallArg {
    ExpandedCallArg {
        name: Some(name.to_string()),
        value,
    }
}

/// `callee(*args)`.
fn call(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args.iter().cloned().map(pos).collect();
    interp.call_function_expanded(callee, &expanded)
}

/// `callee(*args, **kwargs)` with pre-built call arguments.
fn call_args(interp: &mut Interpreter, callee: Value, args: &[ExpandedCallArg]) -> Result<Value> {
    interp.call_function_expanded(callee, args)
}

/// `obj.name(*args)`.
fn call_method(interp: &mut Interpreter, obj: &Value, name: &str, args: &[Value]) -> Result<Value> {
    let method = interp.get_attr(obj, name)?;
    call(interp, method, args)
}

/// `try: f() except Name:` — `Ok(Err(error))` when the exception is handled.
///
/// The handled exception's traceback frames are dropped, as leaving an
/// `except` clause does, so they cannot leak into a later exception.
fn try_except<T>(
    names: &[&'static str],
    f: impl FnOnce() -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match f() {
        Ok(value) => Ok(Ok(value)),
        Err(error) if names.iter().any(|name| error.class_name_is(name)) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().flatten().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(Err(error))
        }
        Err(error) => Err(error),
    }
}

/// `getattr(obj, name, None)`-style lookup: `None` only for `AttributeError`.
fn getattr_opt(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Option<Value>> {
    Ok(try_except(&["AttributeError"], || interp.get_attr(obj, name))?.ok())
}

/// `getattr(obj, name, default)`.
fn getattr_or(interp: &mut Interpreter, obj: &Value, name: &str, default: Value) -> Result<Value> {
    Ok(getattr_opt(interp, obj, name)?.unwrap_or(default))
}

/// `hasattr(obj, name)`.
fn hasattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, obj, name)?.is_some())
}

/// `obj.name = value`.
#[inline]
fn setattr(interp: &mut Interpreter, obj: &Value, name: &str, value: Value) -> Result<()> {
    interp.assign_attr(obj.clone(), name, value)
}

/// `del obj.name`.
#[inline]
fn delattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<()> {
    interp.delete_attr(obj.clone(), name)
}

/// The built-in class `name` (`"int"`, `"str"`, `"tuple"`, ...) as a value.
fn builtin_type(name: &'static str) -> Value {
    primitive_class_by_name(name)
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function(name))
}

/// `object` as a value.
fn object_class() -> Value {
    Value::py_class(crate::interpreter::object_class_singleton())
}

/// The built-in exception class `name` as a value.
fn exc_class(name: &'static str) -> Value {
    lookup_exc_class(name)
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function(name))
}

/// A fresh `Name(message)` exception instance (not raised).
fn new_exc(interp: &mut Interpreter, name: &'static str, message: String) -> Result<Value> {
    call(interp, exc_class(name), &[Value::string(message)])
}

/// `raise Name(message)`, built through the class so the instance carries
/// exactly CPython's `args`.
fn raise_new(interp: &mut Interpreter, name: &'static str, message: String) -> PyError {
    match new_exc(interp, name, message) {
        Ok(instance) => PyError::raised(instance),
        Err(error) => error,
    }
}

fn type_error(interp: &mut Interpreter, message: String) -> PyError {
    raise_new(interp, "TypeError", message)
}

fn value_error(interp: &mut Interpreter, message: String) -> PyError {
    raise_new(interp, "ValueError", message)
}

fn attribute_error(interp: &mut Interpreter, message: String) -> PyError {
    raise_new(interp, "AttributeError", message)
}

/// `repr(obj)` as a Rust string.
#[inline]
fn repr(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    render_value_repr(interp, obj)
}

/// `str(obj)` as a Rust string.
fn str_of(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    if let Some(text) = obj.as_str()
        && matches!(obj.kind(), ValueKind::Str(_))
    {
        return Ok(text.to_string());
    }
    let text = call(interp, builtin_type("str"), std::slice::from_ref(obj))?;
    Ok(text.as_str().unwrap_or_default().to_string())
}

/// The text of an exact `str` or `str` subclass instance.
fn text_of(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let backing = instance.borrow().attrs.builtin_data().cloned()?;
    backing.as_str().map(str::to_string)
}

/// `bool(obj)`.
#[inline]
fn truthy(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    interp.truthy_value(obj)
}

/// `a == b` (Python equality, identity short-circuit included).
fn py_eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if same(a, b) {
        return Ok(true);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a is b`.
#[inline]
fn same(a: &Value, b: &Value) -> bool {
    a.is_identical_to(b)
}

/// `item in container`.
fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let found = interp.eval_in(container.clone(), item.clone())?;
    truthy(interp, &found)
}

/// `type(obj)`.
#[inline]
fn type_of(obj: &Value) -> Value {
    value_class(obj)
}

/// The `PyClass` behind a class value.
fn class_rc(value: &Value) -> Option<ClassRc> {
    match value.kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        _ => None,
    }
}

/// `cls.__name__`.
fn class_name(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    if let Some(class) = class_rc(cls) {
        return Ok(class.borrow().name.clone());
    }
    let name = interp.get_attr(cls, "__name__")?;
    str_of(interp, &name)
}

/// `cls.__qualname__`.
fn class_qualname(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    if let Some(class) = class_rc(cls) {
        return Ok(class.borrow().qualname.clone());
    }
    let name = interp.get_attr(cls, "__qualname__")?;
    str_of(interp, &name)
}

/// `cls.__mro__` as a vector.
fn mro_of(interp: &mut Interpreter, cls: &Value) -> Result<Vec<Value>> {
    if let Some(class) = class_rc(cls) {
        return Ok(c3_linearize_classes(&class)
            .into_iter()
            .map(Value::py_class)
            .collect());
    }
    let mro = interp.get_attr(cls, "__mro__")?;
    interp.collect_iterable(&mro)
}

/// `base.__dict__.get(name)` — the class's own namespace, no MRO walk.
fn own_attr(base: &Value, name: &str) -> Option<Value> {
    class_rc(base).and_then(|class| class.borrow().attrs.get(name).cloned())
}

/// `name in base.__dict__`.
fn own_has(base: &Value, name: &str) -> bool {
    class_rc(base).is_some_and(|class| class.borrow().attrs.contains_key(name))
}

/// `isinstance(obj, cls)` for a class whose metaclass defines no
/// `__instancecheck__` (every class this module tests against).
fn is_instance_of(obj: &Value, cls: &ClassRc) -> bool {
    match obj.kind() {
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            class_is_subclass_of(&class, cls)
        }
        ValueKind::PyClass(class) => {
            let meta = class
                .borrow()
                .metatype
                .clone()
                .unwrap_or_else(crate::interpreter::type_class_singleton);
            class_is_subclass_of(&meta, cls)
        }
        _ => false,
    }
}

/// `isinstance(obj, cls)` through the full protocol.
fn isinstance(interp: &mut Interpreter, obj: &Value, cls: &Value) -> Result<bool> {
    if let Some(class) = class_rc(cls)
        && let ValueKind::PyInstance(instance) = obj.kind()
    {
        let obj_class = Rc::clone(&instance.borrow().class);
        if class_is_subclass_of(&obj_class, &class) {
            return Ok(true);
        }
    }
    let result = call(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls.clone()],
    )?;
    truthy(interp, &result)
}

/// `issubclass(sub, cls)` for two classes without a custom
/// `__subclasscheck__`; `false` when `sub` is not a class.
fn is_subclass_of(sub: &Value, cls: &ClassRc) -> bool {
    class_rc(sub).is_some_and(|class| class_is_subclass_of(&class, cls))
}

/// `isinstance(value, int)` (exact `int`, `bool`, or an `int` subclass).
fn is_int(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_) => true,
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            primitive_class_by_name("int").is_some_and(|int| class_is_subclass_of(&class, &int))
        }
        _ => false,
    }
}

/// The integer value of an `int` instance (exact, `bool`, or subclass).
fn int_of(value: &Value) -> Option<PyBigInt> {
    if let Some(n) = pyrust_core::value_to_bigint(value) {
        return Some(n);
    }
    if !is_int(value) {
        return None;
    }
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let backing = instance.borrow().attrs.builtin_data().cloned()?;
    pyrust_core::value_to_bigint(&backing)
}

#[inline]
fn int_value(n: PyBigInt) -> Value {
    pyrust_core::value_from_bigint(n)
}

/// `isinstance(value, str)`.
fn is_str(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Str(_) => true,
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            primitive_class_by_name("str")
                .is_some_and(|str_class| class_is_subclass_of(&class, &str_class))
        }
        _ => false,
    }
}

/// `isinstance(value, tuple)` and the tuple's items (subclasses included).
fn tuple_items(value: &Value) -> Option<Vec<Value>> {
    if let Some(items) = value.as_tuple() {
        return Some(items.to_vec());
    }
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let class = Rc::clone(&instance.borrow().class);
    let tuple = primitive_class_by_name("tuple")?;
    if !class_is_subclass_of(&class, &tuple) {
        return None;
    }
    let backing = instance.borrow().attrs.builtin_data().cloned()?;
    backing.as_tuple().map(<[Value]>::to_vec)
}

/// `obj[key]`.
#[inline]
fn getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key.clone())
}

/// `obj[key] = value`.
#[inline]
fn setitem(interp: &mut Interpreter, obj: &Value, key: &Value, value: &Value) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, obj.clone(), key.clone(), value.clone())
}

/// `len(obj)`.
#[inline]
fn len_of(interp: &mut Interpreter, obj: &Value) -> Result<i64> {
    interp.object_len(obj)
}

/// `list(iterable)` as a vector.
#[inline]
fn collect(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
    interp.collect_iterable(iterable)
}

/// `d.get(key)` for an exact dict: `Ok(Err(TypeError))` when `key` is
/// unhashable, so callers can fall back to a linear scan like CPython.
fn dict_get(
    interp: &mut Interpreter,
    dict: &Value,
    key: &Value,
) -> Result<std::result::Result<Option<Value>, PyError>> {
    if dict.as_dict().is_none() {
        return try_except(&["TypeError"], || {
            let result = try_except(&["KeyError"], || getitem(interp, dict, key))?;
            Ok(result.ok())
        });
    }
    try_except(&["TypeError"], || {
        Ok(interp.dict_lookup_value(dict, key)?.map(|(_, value)| value))
    })
}

/// `d[key] = value` for an exact dict (falls back to `__setitem__`).
fn dict_set(interp: &mut Interpreter, dict: &Value, key: Value, value: Value) -> Result<()> {
    if dict.as_dict().is_some() {
        return interp.dict_set_value(dict, key, value);
    }
    setitem(interp, dict, &key, &value)
}

/// `(key, value)` pairs of a mapping (`dict(mapping).items()` order).
fn dict_items(interp: &mut Interpreter, dict: &Value) -> Result<Vec<(Value, Value)>> {
    if let Some(items) = dict.dict_with(|map| {
        map.iter()
            .map(|(key, value)| (key_ref_to_value(key), value.clone()))
            .collect::<Vec<_>>()
    }) {
        return Ok(items);
    }
    let items = call_method(interp, dict, "items", &[])?;
    let mut out = Vec::new();
    for item in collect(interp, &items)? {
        let pair = collect(interp, &item)?;
        let [key, value] = <[Value; 2]>::try_from(pair)
            .map_err(|_| PyError::runtime("enum: mapping item is not a pair".into()))?;
        out.push((key, value));
    }
    Ok(out)
}

/// A plain-string list value.
fn str_list(names: &[String]) -> Value {
    Value::list(
        names
            .iter()
            .map(|name| Value::string(name.as_str()))
            .collect(),
    )
}

/// The strings of a list/tuple of `str` values.
fn strings_of(interp: &mut Interpreter, value: &Value) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for item in collect(interp, value)? {
        out.push(str_of(interp, &item)?);
    }
    Ok(out)
}

/// `s.replace(',', ' ').split()`.
fn split_names(text: &str) -> Vec<String> {
    text.replace(',', " ")
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// `sys.modules[name]`.
fn sys_module(interp: &mut Interpreter, name: &Value) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys, "modules")?;
    getitem(interp, &modules, name)
}

/// `staticmethod(func)`.
fn staticmethod(interp: &mut Interpreter, func: Value) -> Result<Value> {
    call(interp, builtin_type("staticmethod"), &[func])
}

/// `classmethod(func)`.
fn classmethod(interp: &mut Interpreter, func: Value) -> Result<Value> {
    call(interp, builtin_type("classmethod"), &[func])
}

/// `isinstance(value, staticmethod)` and its `__func__`.
fn staticmethod_func(interp: &mut Interpreter, value: &Value) -> Result<Option<Value>> {
    let static_class = builtin_type("staticmethod");
    if type_of(value).is_identical_to(&static_class) || isinstance(interp, value, &static_class)? {
        return Ok(Some(interp.get_attr(value, "__func__")?));
    }
    Ok(None)
}

/// `types.MappingProxyType(mapping)`.
fn mapping_proxy(interp: &mut Interpreter, mapping: Value) -> Result<Value> {
    call(interp, builtin_type("mappingproxy"), &[mapping])
}

// ── Lazy generator objects ───────────────────────────────────────────────────

/// One step of a native generator body: `Ok(Some(v))` yields `v`, `Ok(None)`
/// returns.  The state is never borrowed while the step runs Python code.
trait GenBody: 'static {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>>;
}

struct GenCell {
    body: Option<Box<dyn GenBody>>,
}

/// Wrap `body` in a lazy iterator presented as a `generator`, like the
/// generator expressions and `yield` functions of CPython's `Lib/enum.py`.
fn generator(body: impl GenBody) -> Value {
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(GenCell {
            body: Some(Box::new(body)),
        }),
        advance_generator,
        "generator",
        "generator",
        None,
    )))
}

fn advance_generator(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn std::any::Any>>>,
) -> Result<Option<Value>> {
    let body = {
        let mut state = state_rc.borrow_mut();
        let cell = state
            .downcast_mut::<GenCell>()
            .ok_or_else(|| PyError::runtime("internal: enum generator state".into()))?;
        cell.body.take()
    };
    let Some(mut body) = body else {
        return Ok(None);
    };
    match body.step(interp) {
        Ok(Some(value)) => {
            if let Some(cell) = state_rc.borrow_mut().downcast_mut::<GenCell>() {
                cell.body = Some(body);
            }
            Ok(Some(value))
        }
        other => other,
    }
}

/// `(f(item) for item in items)` over a pre-computed item list.
struct MapGen {
    items: std::vec::IntoIter<Value>,
    map: fn(&mut Interpreter, &Value, Value) -> Result<Value>,
    context: Value,
}

impl GenBody for MapGen {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self.items.next() {
            Some(item) => (self.map)(interp, &self.context, item).map(Some),
            None => Ok(None),
        }
    }
}

fn identity_map(_interp: &mut Interpreter, _context: &Value, item: Value) -> Result<Value> {
    Ok(item)
}

// ── CPython `def` argument binding ───────────────────────────────────────────

/// The signature of one `def` in `Lib/enum.py`.
struct Sig {
    /// `co_qualname` (`"EnumType.__call__"`).
    qualname: &'static str,
    /// Positional-or-keyword parameters, `self` included.
    params: &'static [&'static str],
    /// Leading `params` that are positional-only (`/`).
    posonly: usize,
    /// How many trailing `params` have defaults.
    defaults: usize,
    /// `*args` present.
    var_pos: bool,
    /// Keyword-only parameters; every one in `Lib/enum.py` has a default.
    kwonly: &'static [&'static str],
    /// `**kwargs` present.
    var_kw: bool,
}

/// Arguments bound to a [`Sig`]: the positional-or-keyword slots followed by
/// the keyword-only slots, `None` where the default applies.
struct Bound {
    slots: Vec<Option<Value>>,
    var_pos: Vec<Value>,
    var_kw: Vec<(String, Value)>,
}

impl Bound {
    fn take(&mut self, i: usize) -> Option<Value> {
        self.slots[i].take()
    }

    fn take_or(&mut self, i: usize, default: impl FnOnce() -> Value) -> Value {
        self.slots[i].take().unwrap_or_else(default)
    }

    fn take_or_none(&mut self, i: usize) -> Value {
        self.take_or(i, Value::none)
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// `'a'`, `'a' and 'b'`, `'a', 'b', and 'c'` (CPython's `format_missing`).
fn format_names(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    match quoted.len() {
        0 => String::new(),
        1 => quoted[0].clone(),
        2 => format!("{} and {}", quoted[0], quoted[1]),
        n => format!("{}, and {}", quoted[..n - 1].join(", "), quoted[n - 1]),
    }
}

/// Bind call arguments the way CPython's `initialize_locals` binds a Python
/// function's, with its `TypeError` wordings and check order.
fn bind(interp: &mut Interpreter, sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    let n = sig.params.len();
    let mut slots: Vec<Option<Value>> = vec![None; n + sig.kwonly.len()];
    let mut var_pos = Vec::new();
    let mut given = 0usize;
    for arg in args.iter().filter(|a| a.name.is_none()) {
        if given < n {
            slots[given] = Some(arg.value.clone());
        } else if sig.var_pos {
            var_pos.push(arg.value.clone());
        }
        given += 1;
    }
    let mut var_kw = Vec::new();
    let mut posonly_as_kw: Vec<&str> = Vec::new();
    for arg in args {
        let Some(name) = &arg.name else { continue };
        match sig
            .params
            .iter()
            .chain(sig.kwonly.iter())
            .position(|p| p == name)
        {
            Some(i) if i < sig.posonly => {
                if sig.var_kw {
                    var_kw.push((name.clone(), arg.value.clone()));
                } else {
                    posonly_as_kw.push(sig.params[i]);
                }
            }
            Some(i) if slots[i].is_some() => {
                return Err(type_error(
                    interp,
                    format!(
                        "{}() got multiple values for argument '{name}'",
                        sig.qualname
                    ),
                ));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None if sig.var_kw => var_kw.push((name.clone(), arg.value.clone())),
            None => {
                return Err(type_error(
                    interp,
                    format!(
                        "{}() got an unexpected keyword argument '{name}'",
                        sig.qualname
                    ),
                ));
            }
        }
    }
    if !posonly_as_kw.is_empty() {
        return Err(type_error(
            interp,
            format!(
                "{}() got some positional-only arguments passed as keyword arguments: '{}'",
                sig.qualname,
                posonly_as_kw.join(", ")
            ),
        ));
    }
    if given > n && !sig.var_pos {
        let kwonly_given = slots[n..].iter().filter(|s| s.is_some()).count();
        let (takes, plural_s) = if sig.defaults > 0 {
            (format!("from {} to {n}", n - sig.defaults), "s")
        } else {
            (n.to_string(), plural(n))
        };
        let kwonly_sig = if kwonly_given > 0 {
            format!(
                " positional argument{} (and {kwonly_given} keyword-only argument{})",
                plural(given),
                plural(kwonly_given)
            )
        } else {
            String::new()
        };
        return Err(type_error(
            interp,
            format!(
                "{}() takes {takes} positional argument{plural_s} but {given}{kwonly_sig} {} given",
                sig.qualname,
                if given == 1 && kwonly_given == 0 {
                    "was"
                } else {
                    "were"
                }
            ),
        ));
    }
    let required = n - sig.defaults;
    let missing: Vec<&str> = (0..required)
        .filter(|&i| slots[i].is_none())
        .map(|i| sig.params[i])
        .collect();
    if !missing.is_empty() {
        return Err(type_error(
            interp,
            format!(
                "{}() missing {} required positional argument{}: {}",
                sig.qualname,
                missing.len(),
                plural(missing.len()),
                format_names(&missing)
            ),
        ));
    }
    Ok(Bound {
        slots,
        var_pos,
        var_kw,
    })
}

/// A `def`-style signature literal.
const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    }
}
