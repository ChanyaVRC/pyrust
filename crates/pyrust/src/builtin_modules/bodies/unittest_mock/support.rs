//! Shared plumbing for the native `unittest.mock` port: the per-interpreter
//! `gil_local!` module state, CPython `def`-style argument binding, and the
//! attribute / call / raise helpers every mock class method is built from.
//!
//! Mock state lives in each mock's instance `__dict__` exactly as in CPython
//! (`_mock_children`, `_mock_return_value`, ...), so Python code that peeks
//! at those attributes, and Python subclasses that override the private hook
//! methods, keep working unchanged.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, lookup_exc_class, value_class,
};
use crate::value::{PyClass, PyDict, PyInstance, PyKey, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{getattr_opt, repr_of, truthy, try_except};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// The classes and singletons of the newest `unittest.mock` generation.
pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) non_callable_mock: ClassRc,
    pub(super) callable_mixin: ClassRc,
    pub(super) mock: ClassRc,
    pub(super) magic_mixin: ClassRc,
    pub(super) non_callable_magic_mock: ClassRc,
    pub(super) magic_mock: ClassRc,
    pub(super) magic_proxy: ClassRc,
    pub(super) async_mock_mixin: ClassRc,
    pub(super) async_mock: ClassRc,
    pub(super) call_cls: ClassRc,
    pub(super) call_list_cls: ClassRc,
    pub(super) sentinel_object_cls: ClassRc,
    pub(super) spec_state_cls: ClassRc,
    pub(super) mock_iter_cls: ClassRc,
    pub(super) async_iterator_cls: ClassRc,
    pub(super) patch_cls: ClassRc,
    pub(super) patch_dict_cls: ClassRc,
    pub(super) invalid_spec_error: ClassRc,
    /// Hidden `function`-like class of the native closures.
    pub(super) function_cls: ClassRc,
    /// Hidden bound-method class of [`State::function_cls`] instances.
    pub(super) method_cls: ClassRc,
    /// Hidden context manager returned by `_patch.decoration_helper`.
    pub(super) decoration_helper_cls: ClassRc,
    /// The module-level `sentinel`: its `_sentinels` dict is the
    /// per-interpreter registry of named `_SentinelObject`s.
    pub(super) sentinel: Value,
    /// `sentinel.DEFAULT`, `sentinel.MISSING` and `sentinel.DELETED`.
    pub(super) default: Value,
    pub(super) missing: Value,
    pub(super) deleted: Value,
    /// The module-level `call` object.
    pub(super) call: Value,
    /// `NonCallableMock._lock`.
    pub(super) lock: Value,
    /// `_CODE_SIG` / `_CODE_ATTRS` for the `__code__` of `AsyncMock`s.
    pub(super) code_sig: Value,
    pub(super) code_attrs: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native methods have no module globals of their own; they need the
//     classes of their own generation (for `_is_instance_mock`, the child
//     mock factories, `_Call`) and the module singletons (`DEFAULT`,
//     `_patch._active_patches`, ...).
// (b) Each interpreter (GIL context) has its own slot; a re-import replaces
//     it with the newest generation.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(state)));
}

pub(super) fn state() -> Result<Rc<State>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("unittest.mock: module state is not initialised".into()))
}

/// A module global read at call time (`FILTER_DIR`, `file_spec`, ...).
pub(super) fn global(name: &str) -> Result<Value> {
    let st = state()?;
    let value = st.module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// Rebind a module global (`global file_spec`).
pub(super) fn set_global(name: &str, value: Value) -> Result<()> {
    let st = state()?;
    st.module.borrow_mut().insert_attr(name.to_string(), value);
    Ok(())
}

pub(super) fn default() -> Result<Value> {
    Ok(state()?.default.clone())
}

pub(super) fn is_default(value: &Value) -> Result<bool> {
    Ok(value.is_identical_to(&state()?.default))
}

// ---------------------------------------------------------------------------
// CPython `def` argument binding
// ---------------------------------------------------------------------------

/// The signature of one Python-level `def` of `Lib/unittest/mock.py`.
pub(super) struct Sig {
    /// `co_qualname`, used in the `TypeError` messages.
    pub(super) name: &'static str,
    /// Positional parameters (positional-only first), `self` included.
    pub(super) params: &'static [&'static str],
    /// How many leading `params` are positional-only.
    pub(super) posonly: usize,
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// Keyword-only parameters (all have defaults in `mock.py`).
    pub(super) kwonly: &'static [&'static str],
    /// `**kwargs` present.
    pub(super) varkw: bool,
}

impl Sig {
    pub(super) const fn new(name: &'static str, params: &'static [&'static str]) -> Self {
        Sig {
            name,
            params,
            posonly: 0,
            defaults: 0,
            kwonly: &[],
            varkw: false,
        }
    }

    pub(super) const fn posonly(mut self, n: usize) -> Self {
        self.posonly = n;
        self
    }

    pub(super) const fn defaults(mut self, n: usize) -> Self {
        self.defaults = n;
        self
    }

    pub(super) const fn kwonly(mut self, names: &'static [&'static str]) -> Self {
        self.kwonly = names;
        self
    }

    pub(super) const fn varkw(mut self) -> Self {
        self.varkw = true;
        self
    }
}

/// Arguments bound to a [`Sig`].
pub(super) struct Bound {
    slots: Vec<Option<Value>>,
    /// The `**kwargs` dict, in call order.
    pub(super) kwargs: Vec<(String, Value)>,
}

impl Bound {
    /// The value bound to parameter `i` (positional, then keyword-only).
    pub(super) fn get(&self, i: usize) -> Option<Value> {
        self.slots[i].clone()
    }

    pub(super) fn or(&self, i: usize, default: impl FnOnce() -> Value) -> Value {
        self.slots[i].clone().unwrap_or_else(default)
    }

    pub(super) fn or_none(&self, i: usize) -> Value {
        self.or(i, Value::none)
    }

    /// The bound value of a required parameter.
    pub(super) fn req(&self, i: usize) -> Value {
        self.slots[i].clone().unwrap_or_else(Value::none)
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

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
pub(super) fn bind(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    let n = sig.params.len();
    let mut slots: Vec<Option<Value>> = vec![None; n + sig.kwonly.len()];
    let mut given = 0usize;
    for arg in args.iter().filter(|a| a.name.is_none()) {
        if given < n {
            slots[given] = Some(arg.value.clone());
        }
        given += 1;
    }
    let mut kwargs: Vec<(String, Value)> = Vec::new();
    let mut posonly_as_kw: Vec<&str> = Vec::new();
    for arg in args {
        let Some(name) = &arg.name else { continue };
        let found = sig.params[sig.posonly..]
            .iter()
            .position(|p| p == name)
            .map(|i| i + sig.posonly)
            .or_else(|| sig.kwonly.iter().position(|p| p == name).map(|i| i + n));
        match found {
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "{}() got multiple values for argument '{name}'",
                    sig.name
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None if sig.varkw => kwargs.push((name.clone(), arg.value.clone())),
            None => {
                if let Some(p) = sig.params[..sig.posonly].iter().find(|p| *p == name) {
                    posonly_as_kw.push(p);
                    continue;
                }
                return Err(type_error(format!(
                    "{}() got an unexpected keyword argument '{name}'",
                    sig.name
                )));
            }
        }
    }
    if !posonly_as_kw.is_empty() {
        return Err(type_error(format!(
            "{}() got some positional-only arguments passed as keyword arguments: '{}'",
            sig.name,
            posonly_as_kw.join(", ")
        )));
    }
    if given > n {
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
        return Err(type_error(format!(
            "{}() takes {takes} positional argument{plural_s} but {given}{kwonly_sig} {} given",
            sig.name,
            if given == 1 && kwonly_given == 0 {
                "was"
            } else {
                "were"
            }
        )));
    }
    let required = n - sig.defaults;
    let missing: Vec<&str> = (0..required)
        .filter(|&i| slots[i].is_none())
        .map(|i| sig.params[i])
        .collect();
    if !missing.is_empty() {
        return Err(type_error(format!(
            "{}() missing {} required positional argument{}: {}",
            sig.name,
            missing.len(),
            plural(missing.len()),
            format_names(&missing)
        )));
    }
    Ok(Bound { slots, kwargs })
}

/// Positional and keyword call arguments.
pub(super) type CallParts = (Vec<Value>, Vec<(String, Value)>);

/// `self` plus the remaining positional and keyword arguments.
pub(super) type SelfAndRest = (Value, Vec<Value>, Vec<(String, Value)>);

/// Split raw call arguments into `(positional, keywords)`.
pub(super) fn split_args(args: &[ExpandedCallArg]) -> (Vec<Value>, Vec<(String, Value)>) {
    let mut pos = Vec::new();
    let mut kw = Vec::new();
    for arg in args {
        match &arg.name {
            Some(name) => kw.push((name.clone(), arg.value.clone())),
            None => pos.push(arg.value.clone()),
        }
    }
    (pos, kw)
}

/// `self` of a `(self, /, *args, **kwargs)` method, plus the rest.
pub(super) fn self_and_rest(
    sig_name: &'static str,
    args: &[ExpandedCallArg],
) -> Result<SelfAndRest> {
    let (mut pos, kw) = split_args(args);
    if pos.is_empty() {
        return Err(type_error(format!(
            "{sig_name}() missing 1 required positional argument: 'self'"
        )));
    }
    let this = pos.remove(0);
    Ok((this, pos, kw))
}

/// Build call arguments from positional and keyword parts.
pub(super) fn expand(pos: &[Value], kw: &[(String, Value)]) -> Vec<ExpandedCallArg> {
    let mut out: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    out.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    out
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) fn runtime_error(msg: impl Into<String>) -> PyError {
    PyError::named("RuntimeError", msg.into())
}

/// `AttributeError(msg)`.
pub(super) fn attribute_error(msg: impl Into<String>) -> PyError {
    PyError::named("AttributeError", msg.into())
}

/// A bare `AttributeError()` (no arguments).
pub(super) fn bare_attribute_error(interp: &mut Interpreter) -> Result<PyError> {
    let exc = new_exception(interp, "AttributeError", &[])?;
    Ok(PyError::raised(exc))
}

/// `AttributeError(name)` with one argument.
pub(super) fn attribute_error_arg(interp: &mut Interpreter, arg: Value) -> Result<PyError> {
    let exc = new_exception(interp, "AttributeError", &[arg])?;
    Ok(PyError::raised(exc))
}

/// Instantiate the builtin exception `name(*args)`.
pub(super) fn new_exception(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let class = lookup_exc_class(name)
        .ok_or_else(|| PyError::runtime(format!("unittest.mock: missing exception {name}")))?;
    call(interp, &Value::py_class(class), args)
}

/// `raise exc from cause` (`cause` may be `None`, which suppresses the
/// context like `raise ... from None`).
pub(super) fn raise_from(interp: &mut Interpreter, exc: Value, cause: Value) -> PyError {
    if let Some(inst) = exc.as_py_instance_rc() {
        let mut inst = inst.borrow_mut();
        inst.attrs.insert_slot("__cause__", cause);
        inst.attrs
            .insert_slot("__suppress_context__", Value::bool_(true));
    } else {
        let _ = interp;
    }
    PyError::raised(exc)
}

/// `raise AssertionError(msg) from cause`.
pub(super) fn assertion_from(
    interp: &mut Interpreter,
    msg: String,
    cause: Value,
) -> Result<PyError> {
    let exc = new_exception(interp, "AssertionError", &[Value::string(&msg)])?;
    Ok(raise_from(interp, exc, cause))
}

/// `raise AssertionError(msg)`.
pub(super) fn assertion(msg: impl Into<String>) -> PyError {
    PyError::named("AssertionError", msg.into())
}

/// `raise InvalidSpecError(msg)`.
pub(super) fn invalid_spec(interp: &mut Interpreter, msg: String) -> Result<PyError> {
    let cls = Value::py_class(Rc::clone(&state()?.invalid_spec_error));
    let exc = call(interp, &cls, &[Value::string(&msg)])?;
    Ok(PyError::raised(exc))
}

/// `raise value` for an exception class or instance.
pub(super) fn raise_value(interp: &mut Interpreter, value: &Value) -> Result<PyError> {
    if matches!(value.kind(), ValueKind::PyClass(_)) {
        let exc = call(interp, value, &[])?;
        return Ok(PyError::raised(exc));
    }
    Ok(PyError::raised(value.clone()))
}

/// The exception value a native call raised.
pub(super) fn exception_value(interp: &mut Interpreter, error: &PyError) -> Result<Value> {
    interp.materialize_pyerror(error.clone())
}

/// Whether `error` is an instance of the builtin exception class `name`.
pub(super) fn error_is(interp: &mut Interpreter, error: &PyError, name: &str) -> bool {
    crate::builtin_modules::bz2::support::is_exception(interp, error, name)
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

pub(super) fn call(interp: &mut Interpreter, callee: &Value, pos: &[Value]) -> Result<Value> {
    call_kw(interp, callee, pos, &[])
}

pub(super) fn call_kw(
    interp: &mut Interpreter,
    callee: &Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    interp.call_function_expanded(callee.clone(), &expand(pos, kw))
}

/// `callee(*pos, **{k: v})` with `&str` keyword names.
pub(super) fn call_kws(
    interp: &mut Interpreter,
    callee: &Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let kw: Vec<(String, Value)> = kw
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect();
    call_kw(interp, callee, pos, &kw)
}

/// `target.name(*pos, **kw)`.
pub(super) fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_kw(interp, &callee, pos, kw)
}

/// `target.name(*pos)`.
pub(super) fn method0(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    call_method(interp, target, name, pos, &[])
}

/// `builtins.<name>(*pos)`.
pub(super) fn builtin(
    interp: &mut Interpreter,
    name: &'static str,
    pos: &[Value],
) -> Result<Value> {
    call(interp, &Value::builtin_function(name), pos)
}

/// `super(cls, obj).name(*pos, **kw)`.
pub(super) fn super_call(
    interp: &mut Interpreter,
    cls: &ClassRc,
    obj: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let proxy = builtin(
        interp,
        "super",
        &[Value::py_class(Rc::clone(cls)), obj.clone()],
    )?;
    call_method(interp, &proxy, name, pos, kw)
}

/// Import `module` and read its attribute `name`.
pub(super) fn import_attr(interp: &mut Interpreter, module: &str, name: &str) -> Result<Value> {
    let module = interp.load_module(module)?;
    interp.get_attr(&module, name)
}

// ---------------------------------------------------------------------------
// Attributes
// ---------------------------------------------------------------------------

/// `obj.__dict__[name]` (no descriptors, no `__getattr__`).
pub(super) fn dict_get(obj: &Value, name: &str) -> Option<Value> {
    obj.as_py_instance_rc()
        .and_then(|inst| inst.borrow().attrs.get_cloned(name))
}

/// `obj.__dict__[name] = value`.
pub(super) fn dict_set(obj: &Value, name: &str, value: Value) {
    if let Some(inst) = obj.as_py_instance_rc() {
        inst.borrow_mut().attrs.insert(name, value);
    }
}

/// `name in obj.__dict__`.
pub(super) fn dict_has(obj: &Value, name: &str) -> bool {
    obj.as_py_instance_rc()
        .is_some_and(|inst| inst.borrow().attrs.contains_key(name))
}

/// `obj.name`, reading the instance `__dict__` directly first.
///
/// Mock bookkeeping attributes (`_mock_*`) are plain instance-dict entries
/// with no class-level data descriptor, so this is exactly CPython's lookup
/// order without the generic attribute machinery on the hit path.
pub(super) fn attr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    if let Some(value) = dict_get(obj, name) {
        return Ok(value);
    }
    interp.get_attr(obj, name)
}

pub(super) fn getattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    interp.get_attr(obj, name)
}

/// `getattr(obj, name, default)`.
pub(super) fn getattr_or(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    default: Value,
) -> Result<Value> {
    Ok(getattr_opt(interp, obj, name)?.unwrap_or(default))
}

pub(super) fn hasattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, obj, name)?.is_some())
}

/// `obj.name = value` (through `__setattr__`).
pub(super) fn setattr(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(obj.clone(), name, value)
}

/// `del obj.name` (through `__delattr__`).
pub(super) fn delattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<()> {
    interp.delete_attr(obj.clone(), name)
}

/// `object.__setattr__(obj, name, value)`.
pub(super) fn object_setattr(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    if let Some(inst) = obj.as_py_instance_rc() {
        return interp.assign_attr_instance_raw(Rc::clone(inst), name, value);
    }
    builtin(
        interp,
        "object.__setattr__",
        &[obj.clone(), Value::string(name), value],
    )
    .map(|_| ())
}

/// `object.__delattr__(obj, name)`.
pub(super) fn object_delattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<()> {
    if let Some(inst) = obj.as_py_instance_rc() {
        return interp.delete_attr_instance_raw(Rc::clone(inst), name);
    }
    builtin(
        interp,
        "object.__delattr__",
        &[obj.clone(), Value::string(name)],
    )
    .map(|_| ())
}

/// `str` text of a `str` (or subclass) value.
pub(super) fn str_of(value: &Value) -> Option<String> {
    crate::builtin_modules::bz2::support::str_text(value)
}

/// `str(value)`.
pub(super) fn to_str(interp: &mut Interpreter, value: &Value) -> Result<String> {
    interp.render_value_as_str(value)
}

/// `repr(value)`.
pub(super) fn repr(interp: &mut Interpreter, value: &Value) -> Result<String> {
    repr_of(interp, value)
}

/// `id(value)` as an integer.
pub(super) fn id_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    builtin(interp, "id", std::slice::from_ref(value))
}

/// `a == b`.
pub(super) fn eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a != b`.
pub(super) fn ne(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let result = interp.eval_binary(a.clone(), BinaryOp::Ne, b.clone())?;
    truthy(interp, &result)
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, item: &Value, container: &Value) -> Result<bool> {
    let result = interp.eval_binary(item.clone(), BinaryOp::In, container.clone())?;
    truthy(interp, &result)
}

/// `len(value)`.
pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let n = builtin(interp, "len", std::slice::from_ref(value))?;
    match n.kind() {
        ValueKind::Int(n) => Ok(n),
        _ => Err(type_error("len() returned a non-int")),
    }
}

/// `list(iterable)` as a Rust vector.
pub(super) fn to_vec(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
    if let Some(items) = iterable.as_tuple() {
        return Ok(items.to_vec());
    }
    let list = builtin(interp, "list", std::slice::from_ref(iterable))?;
    Ok(list.as_list().map(|l| l.clone()).unwrap_or_default())
}

/// `isinstance(obj, cls)`.
pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, cls: &Value) -> Result<bool> {
    let r = builtin(interp, "isinstance", &[obj.clone(), cls.clone()])?;
    truthy(interp, &r)
}

/// `issubclass(cls, base)`.
pub(super) fn issubclass(interp: &mut Interpreter, cls: &Value, base: &Value) -> Result<bool> {
    let r = builtin(interp, "issubclass", &[cls.clone(), base.clone()])?;
    truthy(interp, &r)
}

/// `callable(obj)`.
pub(super) fn is_callable(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let r = builtin(interp, "callable", std::slice::from_ref(obj))?;
    truthy(interp, &r)
}

/// `type(obj)` as a class handle.
pub(super) fn type_rc(obj: &Value) -> Option<ClassRc> {
    match value_class(obj).kind() {
        ValueKind::PyClass(cls) => Some(Rc::clone(cls)),
        _ => None,
    }
}

/// `isinstance(obj, type)`.
pub(super) fn is_type(obj: &Value) -> bool {
    matches!(obj.kind(), ValueKind::PyClass(_))
}

/// Whether `type(obj)` is a subclass of `cls` (no `__class__` spoofing).
pub(super) fn type_is_subclass(obj: &Value, cls: &ClassRc) -> bool {
    type_rc(obj).is_some_and(|t| class_is_subclass_of(&t, cls))
}

/// `type(obj).__name__`.
pub(super) fn type_name(obj: &Value) -> String {
    crate::interpreter::value_type_name_str(obj).to_string()
}

/// `cls.__name__` of a class value.
pub(super) fn class_name(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    let name = interp.get_attr(cls, "__name__")?;
    Ok(str_of(&name).unwrap_or_default())
}

/// A fresh, empty Python `dict`.
pub(super) fn new_dict() -> Value {
    Value::dict(PyDict::default())
}

/// `d[key]` for a `str` key of a plain dict.
pub(super) fn dict_item(d: &Value, key: &str) -> Option<Value> {
    d.as_dict()
        .and_then(|dict| dict.get(&PyKey::str_from(key)).cloned())
}

/// `d[key] = value` for a plain dict and a `str` key.
pub(super) fn dict_put(d: &Value, key: &str, value: Value) -> Result<()> {
    d.dict_insert(PyKey::str_from(key), value).map(|_| ())
}

/// A dict built from keyword pairs.
pub(super) fn dict_from(kw: &[(String, Value)]) -> Result<Value> {
    let d = new_dict();
    for (k, v) in kw {
        dict_put(&d, k, v.clone())?;
    }
    Ok(d)
}

/// `(key, value)` pairs of a dict (or mapping) in iteration order.
pub(super) fn dict_pairs(interp: &mut Interpreter, d: &Value) -> Result<Vec<(Value, Value)>> {
    if let Some(dict) = d.as_dict() {
        return Ok(dict
            .iter()
            .map(|(k, v)| (crate::interpreter::key_to_value(k.clone()), v.clone()))
            .collect());
    }
    let items = method0(interp, d, "items", &[])?;
    let mut out = Vec::new();
    for pair in to_vec(interp, &items)? {
        let parts = to_vec(interp, &pair)?;
        if parts.len() == 2 {
            out.push((parts[0].clone(), parts[1].clone()));
        }
    }
    Ok(out)
}

/// `str`-keyed pairs of a kwargs-like dict.
pub(super) fn kw_pairs(interp: &mut Interpreter, d: &Value) -> Result<Vec<(String, Value)>> {
    let mut out = Vec::new();
    for (k, v) in dict_pairs(interp, d)? {
        match str_of(&k) {
            Some(k) => out.push((k, v)),
            None => return Err(type_error("keywords must be strings")),
        }
    }
    Ok(out)
}

/// A bare instance of `cls` (`object.__new__(cls)`).
pub(super) fn bare_instance(cls: &ClassRc) -> Value {
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: crate::value::InstanceAttrs::new(),
    })))
}

/// The class value of a class handle.
pub(super) fn cls_value(cls: &ClassRc) -> Value {
    Value::py_class(Rc::clone(cls))
}
