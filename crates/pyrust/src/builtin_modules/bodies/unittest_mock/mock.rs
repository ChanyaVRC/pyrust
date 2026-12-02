//! `Base`, `NonCallableMock`, `CallableMixin` and the `_MockIter` /
//! `_SpecState` helpers: child creation, specs, call recording, side
//! effects and the `assert_*` family.

use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, c3_linearize_classes, class_is_subclass_of,
};
use crate::value::{Value, ValueKind};

use super::call::{call_two, format_call_signature, new_call_list, tuple_items};
use super::helpers::{
    callable, check_and_set_parent, extract_mock, is_exception, is_instance_mock, is_list,
    is_magic, iscoroutinefunction, try_iter,
};
use super::magic::{ALL_SYNC_MAGICS, ASYNC_METHOD_MAGICS, is_all_magic, is_unsupported_magic};
use super::support::{
    ClassRc, Sig, State, assertion, assertion_from, attr, attribute_error, attribute_error_arg,
    bare_instance, bind, builtin, call, call_kw, call_method, class_name, cls_value, contains,
    delattr, dict_get, dict_has, dict_item, dict_put, dict_set, eq, getattr, getattr_opt, id_of,
    invalid_spec, is_default, isinstance, len_of, method0, new_dict, object_delattr,
    object_setattr, raise_value, repr, self_and_rest, setattr, state, str_of, to_str, to_vec,
    truthy, try_except, type_name, type_rc,
};

/// Names assigned through `object.__setattr__` without mock processing.
pub(super) const ALLOWED_NAMES: &[&str] = &[
    "_mock_name",
    "_mock_new_name",
    "_mock_new_parent",
    "_mock_parent",
    "_mock_return_value",
    "_mock_side_effect",
    "await_args",
    "await_args_list",
    "await_count",
    "call_args",
    "call_args_list",
    "call_count",
    "called",
    "mock_calls",
    "return_value",
    "side_effect",
];

/// `_ATTRIB_DENY_LIST`: the `assert_*` method names without the prefix.
pub(super) const ATTRIB_DENY_LIST: &[&str] = &[
    "any_call",
    "called",
    "called_once",
    "called_once_with",
    "called_with",
    "has_calls",
    "not_called",
];

const ASSERT_PREFIXES: &[&str] = &["assert", "assret", "asert", "aseert", "assrt"];

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// `self._mock_name or 'mock'`.
fn name_or_mock(interp: &mut Interpreter, this: &Value) -> Result<String> {
    let name = attr(interp, this, "_mock_name")?;
    if truthy(interp, &name)? {
        to_str(interp, &name)
    } else {
        Ok("mock".to_string())
    }
}

/// `%s` of an integer-ish attribute (`call_count`).
fn str_attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<String> {
    let value = getattr(interp, this, name)?;
    to_str(interp, &value)
}

/// `self.call_count` as an integer comparison helper.
fn count_is(interp: &mut Interpreter, this: &Value, name: &str, n: i64) -> Result<bool> {
    let value = getattr(interp, this, name)?;
    eq(interp, &value, &Value::int(n))
}

/// The value of `super(cls, this).__init__` that CPython would call next,
/// skipping the no-op `Base.__init__`.
pub(super) fn super_init(
    interp: &mut Interpreter,
    cls: &ClassRc,
    this: &Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<()> {
    let Some(ty) = type_rc(this) else {
        return Ok(());
    };
    let mut after = false;
    let mut found = None;
    for klass in c3_linearize_classes(&ty) {
        if after && let Some(init) = klass.borrow().attrs.get("__init__").cloned() {
            found = Some(init);
            break;
        }
        if Rc::ptr_eq(&klass, cls) {
            after = true;
        }
    }
    let Some(init) = found else {
        return Ok(());
    };
    if let ValueKind::BuiltinFunction(name) = init.kind()
        && name == "unittest.mock.Base.__init__"
    {
        return Ok(());
    }
    let mut all = Vec::with_capacity(pos.len() + 1);
    all.push(this.clone());
    all.extend_from_slice(pos);
    call_kw(interp, &init, &all, kw).map(|_| ())
}

/// `type(self).__mro__[1]`.
fn mro_second(this: &Value) -> Option<ClassRc> {
    let ty = type_rc(this)?;
    c3_linearize_classes(&ty).into_iter().nth(1)
}

/// `self._mock_children` (a plain dict).
fn children(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    attr(interp, this, "_mock_children")
}

/// `self._mock_children.get(name, default)`.
fn child_get(interp: &mut Interpreter, children: &Value, name: &str) -> Result<Option<Value>> {
    if children.as_dict().is_some() {
        return Ok(dict_item(children, name));
    }
    let missing = state()?.missing.clone();
    let value = method0(
        interp,
        children,
        "get",
        &[Value::string(name), missing.clone()],
    )?;
    Ok((!value.is_identical_to(&missing)).then_some(value))
}

fn child_set(interp: &mut Interpreter, children: &Value, name: &str, value: Value) -> Result<()> {
    if children.as_dict().is_some() {
        return dict_put(children, name, value);
    }
    method0(
        interp,
        children,
        "__setitem__",
        &[Value::string(name), value],
    )
    .map(|_| ())
}

fn is_spec_state(st: &State, value: &Value) -> bool {
    super::support::type_is_subclass(value, &st.spec_state_cls)
}

/// `with NonCallableMock._lock:`.
fn with_lock<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<T> {
    let lock = state()?.lock.clone();
    if lock.is_none() {
        return body(interp);
    }
    method0(interp, &lock, "acquire", &[])?;
    let result = body(interp);
    let released = method0(interp, &lock, "release", &[]);
    let value = result?;
    released?;
    Ok(value)
}

// ---------------------------------------------------------------------------
// Base / _MockIter / _SpecState
// ---------------------------------------------------------------------------

/// `Base.__init__(self, /, *args, **kwargs)`.
pub(super) fn base_init(args: &[ExpandedCallArg]) -> Result<Value> {
    self_and_rest("Base.__init__", args)?;
    Ok(Value::none())
}

/// `_MockIter.__init__(self, obj)`.
pub(super) fn mock_iter_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_MockIter.__init__", &["self", "obj"]);
    let b = bind(&SIG, args)?;
    let it = builtin(interp, "iter", &[b.req(1)])?;
    setattr(interp, &b.req(0), "obj", it)?;
    Ok(Value::none())
}

/// `_MockIter.__next__(self)`.
pub(super) fn mock_iter_next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_MockIter.__next__", &["self"]);
    let b = bind(&SIG, args)?;
    let it = attr(interp, &b.req(0), "obj")?;
    builtin(interp, "next", &[it])
}

/// `_SpecState.__init__(self, spec, spec_set=False, parent=None, name=None, ids=None, instance=False)`.
pub(super) fn spec_state_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "_SpecState.__init__",
        &[
            "self", "spec", "spec_set", "parent", "name", "ids", "instance",
        ],
    )
    .defaults(5);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    setattr(interp, &this, "spec", b.req(1))?;
    setattr(interp, &this, "ids", b.or_none(5))?;
    setattr(interp, &this, "spec_set", b.or(2, || Value::bool_(false)))?;
    setattr(interp, &this, "parent", b.or_none(3))?;
    setattr(interp, &this, "instance", b.or(6, || Value::bool_(false)))?;
    setattr(interp, &this, "name", b.or_none(4))?;
    Ok(Value::none())
}

/// A native `_SpecState(spec, spec_set, parent, name, ids, instance)`.
pub(super) fn new_spec_state(
    st: &State,
    spec: Value,
    spec_set: Value,
    parent: Value,
    name: Value,
    instance: Value,
) -> Value {
    let obj = bare_instance(&st.spec_state_cls);
    dict_set(&obj, "spec", spec);
    dict_set(&obj, "ids", Value::none());
    dict_set(&obj, "spec_set", spec_set);
    dict_set(&obj, "parent", parent);
    dict_set(&obj, "instance", instance);
    dict_set(&obj, "name", name);
    obj
}

// ---------------------------------------------------------------------------
// NonCallableMock.__new__ / __init__
// ---------------------------------------------------------------------------

const NCM_NEW_SIG: Sig = Sig::new(
    "NonCallableMock.__new__",
    &[
        "cls",
        "spec",
        "wraps",
        "name",
        "spec_set",
        "parent",
        "_spec_state",
        "_new_name",
        "_new_parent",
        "_spec_as_instance",
        "_eat_self",
        "unsafe",
    ],
)
.defaults(11)
.varkw();

const NCM_INIT_SIG: Sig = Sig::new(
    "NonCallableMock.__init__",
    &[
        "self",
        "spec",
        "wraps",
        "name",
        "spec_set",
        "parent",
        "_spec_state",
        "_new_name",
        "_new_parent",
        "_spec_as_instance",
        "_eat_self",
        "unsafe",
    ],
)
.defaults(11)
.varkw();

/// `NonCallableMock.__new__`: every instance gets its own subclass so magic
/// methods can be set on the class without stomping on other mocks.
pub(super) fn ncm_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let b = bind(&NCM_NEW_SIG, args)?;
    let cls = b.req(0);
    let ValueKind::PyClass(cls_rc) = cls.kind() else {
        return Err(super::support::type_error(
            "object.__new__(X): X is not a type object",
        ));
    };
    let cls_rc = Rc::clone(cls_rc);
    let st = state()?;
    let mut bases = vec![cls.clone()];
    if !class_is_subclass_of(&cls_rc, &st.async_mock_mixin) {
        // Check if spec is an async object or function
        let spec_set = b.or_none(4);
        let spec_arg = if truthy(interp, &spec_set)? {
            spec_set
        } else {
            b.or_none(1)
        };
        if !spec_arg.is_none() && super::helpers::is_async_obj(interp, &spec_arg)? {
            bases = vec![cls_value(&st.async_mock_mixin), cls.clone()];
        }
    }
    let name = class_name(interp, &cls)?;
    let doc = getattr(interp, &cls, "__doc__")?;
    let ns = new_dict();
    dict_put(&ns, "__doc__", doc)?;
    dict_put(&ns, "__module__", Value::string("unittest.mock"))?;
    let new_cls = builtin(
        interp,
        "type",
        &[Value::string(&name), Value::tuple(bases), ns],
    )?;
    let ValueKind::PyClass(new_rc) = new_cls.kind() else {
        return Err(PyError::runtime(
            "unittest.mock: type() did not return a class".into(),
        ));
    };
    Ok(bare_instance(new_rc))
}

/// `NonCallableMock.__init__`.
pub(super) fn ncm_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let b = bind(&NCM_INIT_SIG, args)?;
    let this = b.req(0);
    let mut spec = b.or_none(1);
    let wraps = b.or_none(2);
    let name = b.or_none(3);
    let mut spec_set = b.or_none(4);
    let parent = b.or_none(5);
    let spec_state = b.or_none(6);
    let new_name = b.or(7, || Value::string(""));
    let mut new_parent = b.or_none(8);
    let spec_as_instance = b.or(9, || Value::bool_(false));
    let mut eat_self = b.or_none(10);
    let unsafe_ = b.or(11, || Value::bool_(false));
    let st = state()?;

    if new_parent.is_none() {
        new_parent = parent.clone();
    }
    dict_set(&this, "_mock_parent", parent.clone());
    dict_set(&this, "_mock_name", name.clone());
    dict_set(&this, "_mock_new_name", new_name);
    dict_set(&this, "_mock_new_parent", new_parent);
    dict_set(&this, "_mock_sealed", Value::bool_(false));

    if !spec_set.is_none() {
        spec = spec_set;
        spec_set = Value::bool_(true);
    }
    if eat_self.is_none() {
        eat_self = Value::bool_(!parent.is_none());
    }

    call_method(
        interp,
        &this,
        "_mock_add_spec",
        &[spec.clone(), spec_set.clone(), spec_as_instance, eat_self],
        &[],
    )?;

    dict_set(&this, "_mock_children", new_dict());
    dict_set(&this, "_mock_wraps", wraps.clone());
    dict_set(&this, "_mock_delegate", Value::none());

    dict_set(&this, "_mock_called", Value::bool_(false));
    dict_set(&this, "_mock_call_args", Value::none());
    dict_set(&this, "_mock_call_count", Value::int(0));
    dict_set(
        &this,
        "_mock_call_args_list",
        new_call_list(&st, Vec::new()),
    );
    dict_set(&this, "_mock_mock_calls", new_call_list(&st, Vec::new()));

    dict_set(&this, "method_calls", new_call_list(&st, Vec::new()));
    dict_set(&this, "_mock_unsafe", unsafe_);

    if !b.kwargs.is_empty() {
        call_method(interp, &this, "configure_mock", &[], &b.kwargs)?;
    }

    super_init(
        interp,
        &st.non_callable_mock,
        &this,
        &[spec, wraps, name, spec_set, parent, spec_state],
        &[],
    )?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Specs, attach_mock, configure_mock, reset_mock
// ---------------------------------------------------------------------------

/// `NonCallableMock.attach_mock(self, mock, attribute)`.
pub(super) fn attach_mock(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "NonCallableMock.attach_mock",
        &["self", "mock", "attribute"],
    );
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let mock = b.req(1);
    let attribute = b.req(2);
    let inner = extract_mock(interp, &mock)?;
    setattr(interp, &inner, "_mock_parent", Value::none())?;
    setattr(interp, &inner, "_mock_new_parent", Value::none())?;
    setattr(interp, &inner, "_mock_name", Value::string(""))?;
    setattr(interp, &inner, "_mock_new_name", Value::none())?;
    let name = attribute_name(&attribute)?;
    setattr(interp, &this, &name, mock)?;
    Ok(Value::none())
}

fn attribute_name(value: &Value) -> Result<String> {
    str_of(value).ok_or_else(|| {
        super::support::type_error(format!(
            "attribute name must be string, not '{}'",
            type_name(value)
        ))
    })
}

/// `NonCallableMock.mock_add_spec(self, spec, spec_set=False)`.
pub(super) fn mock_add_spec(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    set_magics: bool,
) -> Result<Value> {
    let sig = Sig::new(qualname, &["self", "spec", "spec_set"]).defaults(1);
    let b = bind(&sig, args)?;
    let this = b.req(0);
    call_method(
        interp,
        &this,
        "_mock_add_spec",
        &[b.req(1), b.or(2, || Value::bool_(false))],
        &[],
    )?;
    if set_magics {
        call_method(interp, &this, "_mock_set_magics", &[], &[])?;
    }
    Ok(Value::none())
}

/// `NonCallableMock._mock_add_spec(self, spec, spec_set, _spec_as_instance=False, _eat_self=False)`.
pub(super) fn mock_add_spec_impl(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "NonCallableMock._mock_add_spec",
        &["self", "spec", "spec_set", "_spec_as_instance", "_eat_self"],
    )
    .defaults(2);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let mut spec = b.req(1);
    let spec_set = b.req(2);
    let as_instance = b.or(3, || Value::bool_(false));
    let eat_self = b.or(4, || Value::bool_(false));
    let st = state()?;
    if is_instance_mock(&st, &spec) {
        let text = repr(interp, &spec)?;
        return Err(invalid_spec(
            interp,
            format!("Cannot spec a Mock object. [object={text}]"),
        )?);
    }

    let mut spec_class = Value::none();
    let mut spec_signature = Value::none();
    let mut spec_asyncs = Vec::new();

    if !spec.is_none() && !is_list(&spec) {
        let type_cls = super::support::import_attr(interp, "builtins", "type")?;
        spec_class = if isinstance(interp, &spec, &type_cls)? {
            spec.clone()
        } else {
            crate::interpreter::value_class(&spec)
        };
        let res = super::autospec::get_signature_object(interp, &spec, &as_instance, &eat_self)?;
        spec_signature = match res {
            Some((_, sig)) => sig,
            None => Value::none(),
        };
        let spec_list = builtin(interp, "dir", std::slice::from_ref(&spec))?;
        for attr_name in to_vec(interp, &spec_list)? {
            let name = to_str(interp, &attr_name)?;
            let value = getattr_opt(interp, &spec, &name)?.unwrap_or_else(Value::none);
            if iscoroutinefunction(interp, &value)? {
                spec_asyncs.push(attr_name);
            }
        }
        spec = spec_list;
    }

    dict_set(&this, "_spec_class", spec_class);
    dict_set(&this, "_spec_set", spec_set);
    dict_set(&this, "_spec_signature", spec_signature);
    dict_set(&this, "_mock_methods", spec);
    dict_set(&this, "_spec_asyncs", Value::list(spec_asyncs));
    Ok(Value::none())
}

/// `NonCallableMock.reset_mock(self, visited=None, *, return_value=False, side_effect=False)`.
pub(super) fn reset_mock(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.reset_mock", &["self", "visited"])
        .defaults(1)
        .kwonly(&["return_value", "side_effect"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let mut visited = b.or_none(1);
    let return_value = b.or(2, || Value::bool_(false));
    let side_effect = b.or(3, || Value::bool_(false));
    let st = state()?;
    if visited.is_none() {
        visited = Value::list(Vec::new());
    }
    let this_id = id_of(interp, &this)?;
    if contains(interp, &this_id, &visited)? {
        return Ok(Value::none());
    }
    method0(interp, &visited, "append", &[this_id])?;

    setattr(interp, &this, "called", Value::bool_(false))?;
    setattr(interp, &this, "call_args", Value::none())?;
    setattr(interp, &this, "call_count", Value::int(0))?;
    setattr(interp, &this, "mock_calls", new_call_list(&st, Vec::new()))?;
    setattr(
        interp,
        &this,
        "call_args_list",
        new_call_list(&st, Vec::new()),
    )?;
    setattr(
        interp,
        &this,
        "method_calls",
        new_call_list(&st, Vec::new()),
    )?;

    if truthy(interp, &return_value)? {
        setattr(interp, &this, "_mock_return_value", st.default.clone())?;
    }
    if truthy(interp, &side_effect)? {
        setattr(interp, &this, "_mock_side_effect", Value::none())?;
    }

    let kids = children(interp, &this)?;
    let values = method0(interp, &kids, "values", &[])?;
    for child in to_vec(interp, &values)? {
        if is_spec_state(&st, &child) || child.is_identical_to(&st.deleted) {
            continue;
        }
        call_method(
            interp,
            &child,
            "reset_mock",
            std::slice::from_ref(&visited),
            &[
                ("return_value".to_string(), return_value.clone()),
                ("side_effect".to_string(), side_effect.clone()),
            ],
        )?;
    }

    let ret = attr(interp, &this, "_mock_return_value")?;
    if is_instance_mock(&st, &ret) && !ret.is_identical_to(&this) {
        call_method(interp, &ret, "reset_mock", &[visited], &[])?;
    }
    Ok(Value::none())
}

/// `NonCallableMock.configure_mock(self, /, **kwargs)`.
pub(super) fn configure_mock(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, pos, mut kw) = self_and_rest("NonCallableMock.configure_mock", args)?;
    if !pos.is_empty() {
        return Err(super::support::type_error(format!(
            "NonCallableMock.configure_mock() takes 1 positional argument but {} were given",
            pos.len() + 1
        )));
    }
    // we sort on the number of dots so that attributes are set before we
    // set attributes on attributes
    kw.sort_by_key(|(k, _)| k.matches('.').count());
    for (arg, val) in kw {
        let mut parts: Vec<&str> = arg.split('.').collect();
        let last = parts.pop().unwrap_or_default();
        let mut obj = this.clone();
        for entry in parts {
            obj = getattr(interp, &obj, entry)?;
        }
        setattr(interp, &obj, last, val)?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

/// `NonCallableMock.return_value` getter.
pub(super) fn return_value_get(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let mut ret = attr(interp, this, "_mock_return_value")?;
    let delegate = attr(interp, this, "_mock_delegate")?;
    if !delegate.is_none() {
        ret = getattr(interp, &delegate, "return_value")?;
    }
    if is_default(&ret)? && attr(interp, this, "_mock_wraps")?.is_none() {
        ret = call_method(
            interp,
            this,
            "_get_child_mock",
            &[],
            &[
                ("_new_parent".to_string(), this.clone()),
                ("_new_name".to_string(), Value::string("()")),
            ],
        )?;
        setattr(interp, this, "return_value", ret.clone())?;
    }
    Ok(ret)
}

/// `NonCallableMock.return_value` setter.
pub(super) fn return_value_set(interp: &mut Interpreter, this: &Value, value: Value) -> Result<()> {
    let delegate = attr(interp, this, "_mock_delegate")?;
    if !delegate.is_none() {
        return setattr(interp, &delegate, "return_value", value);
    }
    setattr(interp, this, "_mock_return_value", value.clone())?;
    check_and_set_parent(interp, this, &value, None, Some("()"))?;
    Ok(())
}

/// `NonCallableMock.__class__` getter.
pub(super) fn class_get(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let spec_class = attr(interp, this, "_spec_class")?;
    if spec_class.is_none() {
        return Ok(crate::interpreter::value_class(this));
    }
    Ok(spec_class)
}

/// `_delegating_property(name)` getter.
pub(super) fn delegating_get(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    let delegate = attr(interp, this, "_mock_delegate")?;
    if delegate.is_none() {
        return attr(interp, this, &format!("_mock_{name}"));
    }
    getattr(interp, &delegate, name)
}

/// `_delegating_property(name)` setter.
pub(super) fn delegating_set(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    let delegate = attr(interp, this, "_mock_delegate")?;
    if delegate.is_none() {
        dict_set(this, &format!("_mock_{name}"), value);
        return Ok(());
    }
    setattr(interp, &delegate, name, value)
}

/// `NonCallableMock.side_effect` getter.
pub(super) fn side_effect_get(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let delegated = attr(interp, this, "_mock_delegate")?;
    if delegated.is_none() {
        return attr(interp, this, "_mock_side_effect");
    }
    let mut sf = getattr(interp, &delegated, "side_effect")?;
    let st = state()?;
    if !sf.is_none()
        && !super::support::is_callable(interp, &sf)?
        && !super::support::type_is_subclass(&sf, &st.mock_iter_cls)
        && !is_exception(&sf)
    {
        sf = call(interp, &cls_value(&st.mock_iter_cls), &[sf])?;
        setattr(interp, &delegated, "side_effect", sf.clone())?;
    }
    Ok(sf)
}

/// `NonCallableMock.side_effect` setter.
pub(super) fn side_effect_set(interp: &mut Interpreter, this: &Value, value: Value) -> Result<()> {
    let value = try_iter(interp, value)?;
    let delegated = attr(interp, this, "_mock_delegate")?;
    if delegated.is_none() {
        return setattr(interp, this, "_mock_side_effect", value);
    }
    setattr(interp, &delegated, "side_effect", value)
}

// ---------------------------------------------------------------------------
// __getattr__ / __setattr__ / __delattr__ / __dir__ / __repr__
// ---------------------------------------------------------------------------

/// `NonCallableMock.__getattr__(self, name)`.
pub(super) fn ncm_getattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.__getattr__", &["self", "name"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let name_val = b.req(1);
    let name = str_of(&name_val).unwrap_or_default();
    if name == "_mock_methods" || name == "_mock_unsafe" {
        return Err(attribute_error_arg(interp, name_val)?);
    }
    let methods = attr(interp, &this, "_mock_methods")?;
    if !methods.is_none() {
        if !contains(interp, &name_val, &methods)? || is_all_magic(&name) {
            let text = repr(interp, &name_val)?;
            return Err(attribute_error(format!(
                "Mock object has no attribute {text}"
            )));
        }
    } else if is_magic(&name) {
        return Err(attribute_error_arg(interp, name_val)?);
    }
    let unsafe_ = attr(interp, &this, "_mock_unsafe")?;
    if !truthy(interp, &unsafe_)?
        && (!truthy(interp, &methods)? || !contains(interp, &name_val, &methods)?)
        && (ASSERT_PREFIXES.iter().any(|p| name.starts_with(p))
            || ATTRIB_DENY_LIST.contains(&name.as_str()))
    {
        let text = repr(interp, &name_val)?;
        return Err(attribute_error(format!(
            "{text} is not a valid assertion. Use a spec for the mock if {text} is meant to be an attribute."
        )));
    }

    with_lock(interp, |interp| {
        let st = state()?;
        let kids = children(interp, &this)?;
        let result = child_get(interp, &kids, &name)?;
        match result {
            Some(result) if result.is_identical_to(&st.deleted) => {
                Err(attribute_error_arg(interp, name_val.clone())?)
            }
            None => {
                let mut wraps = Value::none();
                let mock_wraps = attr(interp, &this, "_mock_wraps")?;
                if !mock_wraps.is_none() {
                    // XXXX should we get the attribute without triggering code
                    // execution?
                    wraps = getattr(interp, &mock_wraps, &name)?;
                }
                let result = call_method(
                    interp,
                    &this,
                    "_get_child_mock",
                    &[],
                    &[
                        ("parent".to_string(), this.clone()),
                        ("name".to_string(), name_val.clone()),
                        ("wraps".to_string(), wraps),
                        ("_new_name".to_string(), name_val.clone()),
                        ("_new_parent".to_string(), this.clone()),
                    ],
                )?;
                child_set(interp, &kids, &name, result.clone())?;
                Ok(result)
            }
            Some(result) if is_spec_state(&st, &result) => {
                let spec = attr(interp, &result, "spec")?;
                let spec_set = attr(interp, &result, "spec_set")?;
                let instance = attr(interp, &result, "instance")?;
                let parent = attr(interp, &result, "parent")?;
                let child_name = attr(interp, &result, "name")?;
                let created = try_except(interp, "Exception", |interp| {
                    super::autospec::create_autospec(
                        interp,
                        spec.clone(),
                        spec_set,
                        instance,
                        parent,
                        child_name,
                        false,
                        &[],
                    )
                })?;
                let created = match created {
                    Ok(created) => created,
                    Err(error) => {
                        let exc = super::support::exception_value(interp, &error)?;
                        if !super::support::type_is_subclass(&exc, &st.invalid_spec_error) {
                            return Err(error);
                        }
                        let mock_name = dict_get(&this, "_mock_name").unwrap_or_else(Value::none);
                        let target_name = if truthy(interp, &mock_name)? {
                            mock_name
                        } else {
                            this.clone()
                        };
                        let target_text = repr(interp, &target_name)?;
                        let name_text = repr(interp, &name_val)?;
                        let this_text = repr(interp, &this)?;
                        let spec_text = repr(interp, &spec)?;
                        return Err(invalid_spec(
                            interp,
                            format!(
                                "Cannot autospec attr {name_text} from target {target_text} as it has already been mocked out. [target={this_text}, attr={spec_text}]"
                            ),
                        )?);
                    }
                };
                child_set(interp, &kids, &name, created.clone())?;
                Ok(created)
            }
            Some(result) => Ok(result),
        }
    })
}

/// `NonCallableMock._extract_mock_name(self)`.
pub(super) fn extract_mock_name(interp: &mut Interpreter, this: &Value) -> Result<String> {
    let first_new = attr(interp, this, "_mock_new_name")?;
    let mut name_list: Vec<String> = vec![to_str(interp, &first_new)?];
    let mut parent = attr(interp, this, "_mock_new_parent")?;
    let mut last = this.clone();

    let mut dot = if name_list == ["()"] { "" } else { "." };

    while !parent.is_none() {
        last = parent.clone();
        let parent_new = attr(interp, &parent, "_mock_new_name")?;
        let parent_new = to_str(interp, &parent_new)?;
        name_list.push(format!("{parent_new}{dot}"));
        dot = ".";
        if parent_new == "()" {
            dot = "";
        }
        parent = attr(interp, &parent, "_mock_new_parent")?;
    }

    name_list.reverse();
    let last_name = attr(interp, &last, "_mock_name")?;
    let mut first = if truthy(interp, &last_name)? {
        to_str(interp, &last_name)?
    } else {
        "mock".to_string()
    };
    if name_list.len() > 1 && name_list[1] != "()" && name_list[1] != "()." {
        first.push('.');
    }
    name_list[0] = first;
    Ok(name_list.concat())
}

pub(super) fn extract_mock_name_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock._extract_mock_name", &["self"]);
    let b = bind(&SIG, args)?;
    Ok(Value::string(&extract_mock_name(interp, &b.req(0))?))
}

/// `NonCallableMock.__repr__(self)`.
pub(super) fn ncm_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.__repr__", &["self"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let name = method0(interp, &this, "_extract_mock_name", &[])?;
    let name_text = to_str(interp, &name)?;
    let mut name_string = String::new();
    if name_text != "mock" && name_text != "mock." {
        name_string = format!(" name={}", repr(interp, &name)?);
    }
    let mut spec_string = String::new();
    let spec_class = attr(interp, &this, "_spec_class")?;
    if !spec_class.is_none() {
        let spec_set = attr(interp, &this, "_spec_set")?;
        let label = if truthy(interp, &spec_set)? {
            "spec_set"
        } else {
            "spec"
        };
        let class_name_val = getattr(interp, &spec_class, "__name__")?;
        spec_string = format!(" {label}={}", repr(interp, &class_name_val)?);
    }
    let id = id_of(interp, &this)?;
    let id = to_str(interp, &id)?;
    Ok(Value::string(format!(
        "<{}{name_string}{spec_string} id='{id}'>",
        type_name(&this)
    )))
}

/// `NonCallableMock.__dir__(self)`.
pub(super) fn ncm_dir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.__dir__", &["self"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let filter_dir = super::support::global("FILTER_DIR")?;
    if !truthy(interp, &filter_dir)? {
        return builtin(interp, "object.__dir__", &[this]);
    }
    let st = state()?;
    let mut names: Vec<Value> = Vec::new();
    let methods = attr(interp, &this, "_mock_methods")?;
    if truthy(interp, &methods)? {
        names.extend(to_vec(interp, &methods)?);
    }
    let ty = crate::interpreter::value_class(&this);
    let from_type = builtin(interp, "dir", &[ty])?;
    for name in to_vec(interp, &from_type)? {
        if !str_of(&name).is_some_and(|s| s.starts_with('_')) {
            names.push(name);
        }
    }
    let dict = getattr(interp, &this, "__dict__")?;
    for name in to_vec(interp, &dict)? {
        let text = str_of(&name).unwrap_or_default();
        if !text.starts_with('_') || is_magic(&text) {
            names.push(name);
        }
    }
    let kids = children(interp, &this)?;
    for (k, v) in super::support::dict_pairs(interp, &kids)? {
        if !v.is_identical_to(&st.deleted) {
            names.push(k);
        }
    }
    let set = builtin(interp, "set", &[Value::list(names)])?;
    builtin(interp, "sorted", &[set])
}

/// `NonCallableMock.__setattr__(self, name, value)`.
pub(super) fn ncm_setattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.__setattr__", &["self", "name", "value"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let name_val = b.req(1);
    let mut value = b.req(2);
    let name = attribute_name(&name_val)?;
    let st = state()?;

    if ALLOWED_NAMES.contains(&name.as_str()) {
        // property setters go through here
        object_setattr(interp, &this, &name, value)?;
        return Ok(Value::none());
    }
    let spec_set = attr(interp, &this, "_spec_set")?;
    if truthy(interp, &spec_set)? {
        let methods = attr(interp, &this, "_mock_methods")?;
        if !methods.is_none() && !contains(interp, &name_val, &methods)? && !dict_has(&this, &name)
        {
            return Err(attribute_error(format!(
                "Mock object has no attribute '{name}'"
            )));
        }
    }
    if is_unsupported_magic(&name) {
        let text = repr(interp, &name_val)?;
        return Err(attribute_error(format!(
            "Attempting to set unsupported magic method {text}."
        )));
    } else if is_all_magic(&name) {
        let methods = attr(interp, &this, "_mock_methods")?;
        if !methods.is_none() && !contains(interp, &name_val, &methods)? {
            return Err(attribute_error(format!(
                "Mock object has no attribute '{name}'"
            )));
        }
        let ty = crate::interpreter::value_class(&this);
        if !is_instance_mock(&st, &value) {
            let method = super::magic::get_method(&name, value.clone())?;
            setattr(interp, &ty, &name, method)?;
            let original = value;
            value = super::functions::make_function(
                super::functions::Closure::BoundOriginal {
                    original,
                    this: this.clone(),
                },
                "<lambda>",
                "NonCallableMock.__setattr__.<locals>.<lambda>",
            )?;
        } else {
            // only set _new_name and not name so that mock_calls is tracked
            // but not method calls
            check_and_set_parent(interp, &this, &value, None, Some(&name))?;
            setattr(interp, &ty, &name, value.clone())?;
            let kids = children(interp, &this)?;
            child_set(interp, &kids, &name, value.clone())?;
        }
    } else if name == "__class__" {
        setattr(interp, &this, "_spec_class", value)?;
        return Ok(Value::none());
    } else if check_and_set_parent(interp, &this, &value, Some(&name), Some(&name))? {
        let kids = children(interp, &this)?;
        child_set(interp, &kids, &name, value.clone())?;
    }

    let sealed = attr(interp, &this, "_mock_sealed")?;
    if truthy(interp, &sealed)? && !super::support::hasattr(interp, &this, &name)? {
        let mock_name = format!("{}.{name}", extract_mock_name(interp, &this)?);
        return Err(attribute_error(format!("Cannot set {mock_name}")));
    }
    object_setattr(interp, &this, &name, value)?;
    Ok(Value::none())
}

/// `NonCallableMock.__delattr__(self, name)`.
pub(super) fn ncm_delattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.__delattr__", &["self", "name"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let name_val = b.req(1);
    let name = attribute_name(&name_val)?;
    let st = state()?;
    if is_all_magic(&name)
        && let Some(ty) = type_rc(&this)
        && ty.borrow().attrs.contains_key(&name)
    {
        delattr(interp, &cls_value(&ty), &name)?;
        if !dict_has(&this, &name) {
            // for magic methods that are still MagicProxy objects and
            // not set on the instance itself
            return Ok(Value::none());
        }
    }

    let kids = children(interp, &this)?;
    let obj = child_get(interp, &kids, &name)?;
    if dict_has(&this, &name) {
        object_delattr(interp, &this, &name)?;
    } else if obj.as_ref().is_some_and(|o| o.is_identical_to(&st.deleted)) {
        return Err(attribute_error_arg(interp, name_val)?);
    }
    if obj.is_some() {
        method0(
            interp,
            &kids,
            "__delitem__",
            std::slice::from_ref(&name_val),
        )?;
    }
    child_set(interp, &kids, &name, st.deleted.clone())?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Failure messages and call matching
// ---------------------------------------------------------------------------

/// `self._format_mock_call_signature(args, kwargs)`.
pub(super) fn format_mock_call_signature(
    interp: &mut Interpreter,
    this: &Value,
    args: &Value,
    kwargs: &Value,
) -> Result<String> {
    let name = name_or_mock(interp, this)?;
    format_call_signature(interp, &name, args, kwargs)
}

pub(super) fn format_mock_call_signature_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "NonCallableMock._format_mock_call_signature",
        &["self", "args", "kwargs"],
    );
    let b = bind(&SIG, args)?;
    Ok(Value::string(&format_mock_call_signature(
        interp,
        &b.req(0),
        &b.req(1),
        &b.req(2),
    )?))
}

/// Dispatch `self._format_mock_call_signature(args, kwargs)` through `self`.
fn format_sig_via(
    interp: &mut Interpreter,
    this: &Value,
    args: Value,
    kwargs: Value,
) -> Result<String> {
    let text = method0(interp, this, "_format_mock_call_signature", &[args, kwargs])?;
    to_str(interp, &text)
}

/// `self._format_mock_failure_message(args, kwargs, action='call')`.
pub(super) fn format_mock_failure_message(
    interp: &mut Interpreter,
    this: &Value,
    args: Value,
    kwargs: Value,
    action: &str,
) -> Result<String> {
    let expected = format_sig_via(interp, this, args, kwargs)?;
    let call_args = getattr(interp, this, "call_args")?;
    let parts = to_vec(interp, &call_args)?;
    if parts.len() != 2 {
        return Err(super::support::type_error(format!(
            "NonCallableMock._format_mock_call_signature() takes 3 positional arguments but {} were given",
            parts.len() + 1
        )));
    }
    let actual = format_sig_via(interp, this, parts[0].clone(), parts[1].clone())?;
    Ok(format!(
        "expected {action} not found.\nExpected: {expected}\n  Actual: {actual}"
    ))
}

pub(super) fn format_mock_failure_message_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "NonCallableMock._format_mock_failure_message",
        &["self", "args", "kwargs", "action"],
    )
    .defaults(1);
    let b = bind(&SIG, args)?;
    let action = match b.get(3) {
        Some(a) => to_str(interp, &a)?,
        None => "call".to_string(),
    };
    Ok(Value::string(&format_mock_failure_message(
        interp,
        &b.req(0),
        b.req(1),
        b.req(2),
        &action,
    )?))
}

/// `NonCallableMock._get_call_signature_from_name(self, name)`.
pub(super) fn get_call_signature_from_name(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
) -> Result<Value> {
    if !truthy(interp, name)? {
        return attr(interp, this, "_spec_signature");
    }
    let st = state()?;
    let mut sig = Value::none();
    let text = to_str(interp, name)?.replace("()", "");
    let mut kids = children(interp, this)?;
    for part in text.split('.') {
        let child = method0(interp, &kids, "get", &[Value::string(part)])?;
        if child.is_none() || is_spec_state(&st, &child) {
            break;
        }
        // If an autospecced object is attached using attach_mock the
        // child would be a function with mock object as attribute from
        // which signature has to be derived.
        let child = extract_mock(interp, &child)?;
        kids = attr(interp, &child, "_mock_children")?;
        sig = attr(interp, &child, "_spec_signature")?;
    }
    Ok(sig)
}

pub(super) fn get_call_signature_from_name_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "NonCallableMock._get_call_signature_from_name",
        &["self", "name"],
    );
    let b = bind(&SIG, args)?;
    get_call_signature_from_name(interp, &b.req(0), &b.req(1))
}

/// `NonCallableMock._call_matcher(self, _call)`.
pub(super) fn call_matcher(interp: &mut Interpreter, this: &Value, call_: &Value) -> Result<Value> {
    let first = match tuple_items(call_) {
        Some(items) if len_of(interp, call_)? > 2 => items.first().cloned(),
        _ => None,
    };
    let sig = match first {
        Some(first) => method0(interp, this, "_get_call_signature_from_name", &[first])?,
        None => attr(interp, this, "_spec_signature")?,
    };

    if sig.is_none() {
        return Ok(call_.clone());
    }
    let parts = to_vec(interp, call_)?;
    let (name, args, kwargs) = if parts.len() == 2 {
        (Value::string(""), parts[0].clone(), parts[1].clone())
    } else if parts.len() == 3 {
        (parts[0].clone(), parts[1].clone(), parts[2].clone())
    } else {
        return Err(super::support::value_error(
            "too many values to unpack (expected 3)",
        ));
    };
    let bind_fn = getattr(interp, &sig, "bind")?;
    let pos = to_vec(interp, &args)?;
    let kw = super::support::kw_pairs(interp, &kwargs)?;
    match try_except(interp, "TypeError", |interp| {
        call_kw(interp, &bind_fn, &pos, &kw)
    })? {
        Ok(bound) => {
            let bargs = getattr(interp, &bound, "args")?;
            let bkwargs = getattr(interp, &bound, "kwargs")?;
            let call_obj = state()?.call.clone();
            call(interp, &call_obj, &[name, bargs, bkwargs])
        }
        Err(error) => {
            let exc = super::support::exception_value(interp, &error)?;
            method0(interp, &exc, "with_traceback", &[Value::none()])
        }
    }
}

pub(super) fn call_matcher_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock._call_matcher", &["self", "_call"]);
    let b = bind(&SIG, args)?;
    call_matcher(interp, &b.req(0), &b.req(1))
}

/// `self._call_matcher(c)` dispatched through `self`.
fn matcher_via(interp: &mut Interpreter, this: &Value, value: &Value) -> Result<Value> {
    method0(interp, this, "_call_matcher", std::slice::from_ref(value))
}

/// `isinstance(value, Exception)`.
fn is_exception_instance(value: &Value) -> bool {
    let Some(base) = crate::interpreter::lookup_exc_class("Exception") else {
        return false;
    };
    matches!(value.kind(), ValueKind::PyInstance(_))
        && type_rc(value).is_some_and(|cls| class_is_subclass_of(&cls, &base))
}

// ---------------------------------------------------------------------------
// Assertions
// ---------------------------------------------------------------------------

/// `self._calls_repr(prefix)` dispatched through `self`.
fn calls_repr_via(interp: &mut Interpreter, this: &Value, prefix: Option<&str>) -> Result<String> {
    let kw = match prefix {
        Some(p) => vec![("prefix".to_string(), Value::string(p))],
        None => Vec::new(),
    };
    let text = call_method(interp, this, "_calls_repr", &[], &kw)?;
    to_str(interp, &text)
}

pub(super) fn assert_not_called(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.assert_not_called", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    if !count_is(interp, &this, "call_count", 0)? {
        let name = name_or_mock(interp, &this)?;
        let count = str_attr(interp, &this, "call_count")?;
        let calls = calls_repr_via(interp, &this, None)?;
        return Err(assertion(format!(
            "Expected '{name}' to not have been called. Called {count} times.{calls}"
        )));
    }
    Ok(Value::none())
}

pub(super) fn assert_called(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.assert_called", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    if count_is(interp, &this, "call_count", 0)? {
        let name = name_or_mock(interp, &this)?;
        return Err(assertion(format!("Expected '{name}' to have been called.")));
    }
    Ok(Value::none())
}

pub(super) fn assert_called_once(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock.assert_called_once", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    if !count_is(interp, &this, "call_count", 1)? {
        let name = name_or_mock(interp, &this)?;
        let count = str_attr(interp, &this, "call_count")?;
        let calls = calls_repr_via(interp, &this, None)?;
        return Err(assertion(format!(
            "Expected '{name}' to have been called once. Called {count} times.{calls}"
        )));
    }
    Ok(Value::none())
}

/// Shared body of `assert_called_with` / `assert_awaited_with`.
pub(super) fn assert_last_with(
    interp: &mut Interpreter,
    this: &Value,
    pos: Vec<Value>,
    kw: Vec<(String, Value)>,
    attr_name: &str,
    action: &str,
) -> Result<Value> {
    let st = state()?;
    let args_val = Value::tuple(pos.clone());
    let kwargs_val = super::support::dict_from(&kw)?;
    let last = getattr(interp, this, attr_name)?;
    if last.is_none() {
        let expected = format_sig_via(interp, this, args_val, kwargs_val)?;
        if action == "await" {
            return Err(assertion(format!(
                "Expected await: {expected}\nNot awaited"
            )));
        }
        return Err(assertion(format!(
            "expected call not found.\nExpected: {expected}\n  Actual: not called."
        )));
    }
    let expected_call = call_two(&st, &pos, &kw)?;
    let expected = matcher_via(interp, this, &expected_call)?;
    let actual = matcher_via(interp, this, &last)?;
    if !eq(interp, &actual, &expected)? {
        let cause = if is_exception_instance(&expected) {
            expected
        } else {
            Value::none()
        };
        let msg = if action == "await" {
            let text = call_method(
                interp,
                this,
                "_format_mock_failure_message",
                &[args_val, kwargs_val],
                &[("action".to_string(), Value::string("await"))],
            )?;
            to_str(interp, &text)?
        } else {
            let text = method0(
                interp,
                this,
                "_format_mock_failure_message",
                &[args_val, kwargs_val],
            )?;
            to_str(interp, &text)?
        };
        return Err(assertion_from(interp, msg, cause)?);
    }
    Ok(Value::none())
}

pub(super) fn assert_called_with(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("NonCallableMock.assert_called_with", args)?;
    assert_last_with(interp, &this, pos, kw, "call_args", "call")
}

pub(super) fn assert_called_once_with(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("NonCallableMock.assert_called_once_with", args)?;
    if !count_is(interp, &this, "call_count", 1)? {
        let name = name_or_mock(interp, &this)?;
        let count = str_attr(interp, &this, "call_count")?;
        let calls = calls_repr_via(interp, &this, None)?;
        return Err(assertion(format!(
            "Expected '{name}' to be called once. Called {count} times.{calls}"
        )));
    }
    call_method(interp, &this, "assert_called_with", &pos, &kw)
}

/// `[e if isinstance(e, Exception) else None for e in expected]` rendered.
fn errors_repr(interp: &mut Interpreter, expected: &[Value]) -> Result<String> {
    let list: Vec<Value> = expected
        .iter()
        .map(|e| {
            if is_exception_instance(e) {
                e.clone()
            } else {
                Value::none()
            }
        })
        .collect();
    let text = builtin(interp, "format", &[Value::list(list)])?;
    to_str(interp, &text)
}

/// Shared body of `assert_has_calls` / `assert_has_awaits`.
pub(super) fn assert_has(
    interp: &mut Interpreter,
    this: &Value,
    calls: &Value,
    any_order: &Value,
    awaits: bool,
) -> Result<Value> {
    let st = state()?;
    let mut expected = Vec::new();
    for c in to_vec(interp, calls)? {
        expected.push(matcher_via(interp, this, &c)?);
    }
    let cause = expected
        .iter()
        .find(|e| is_exception_instance(e))
        .cloned()
        .unwrap_or_else(Value::none);
    let source_name = if awaits {
        "await_args_list"
    } else {
        "mock_calls"
    };
    let source = getattr(interp, this, source_name)?;
    let mut all = Vec::new();
    for c in to_vec(interp, &source)? {
        all.push(matcher_via(interp, this, &c)?);
    }
    let all_calls = new_call_list(&st, all.clone());
    if !truthy(interp, any_order)? {
        let expected_list = Value::list(expected.clone());
        if !contains(interp, &expected_list, &all_calls)? {
            let problem = if cause.is_none() {
                if awaits {
                    "Awaits not found.".to_string()
                } else {
                    "Calls not found.".to_string()
                }
            } else {
                let errors = errors_repr(interp, &expected)?;
                if awaits {
                    format!("Error processing expected awaits.\nErrors: {errors}")
                } else {
                    format!("Error processing expected calls.\nErrors: {errors}")
                }
            };
            let calls_list = new_call_list(&st, to_vec(interp, calls)?);
            let expected_text = super::call::call_list_repr_value(interp, &calls_list)?;
            let msg = if awaits {
                let actual = to_str(interp, &source)?;
                format!("{problem}\nExpected: {expected_text}\nActual: {actual}")
            } else {
                let actual = calls_repr_via(interp, this, Some("  Actual"))?;
                let actual = actual.trim_end_matches('.');
                format!("{problem}\nExpected: {expected_text}{actual}")
            };
            return Err(assertion_from(interp, msg, cause)?);
        }
        return Ok(Value::none());
    }

    let remaining = Value::list(all);
    let mut not_found = Vec::new();
    for kall in expected {
        let removed = try_except(interp, "ValueError", |interp| {
            method0(interp, &remaining, "remove", std::slice::from_ref(&kall))
        })?;
        if removed.is_err() {
            not_found.push(kall);
        }
    }
    if !not_found.is_empty() {
        let not_found_text = repr(interp, &Value::tuple(not_found))?;
        let msg = if awaits {
            format!("{not_found_text} not all found in await list")
        } else {
            let name = attr(interp, this, "_mock_name")?;
            let name = if truthy(interp, &name)? {
                name
            } else {
                Value::string("mock")
            };
            let name_text = repr(interp, &name)?;
            let remaining_text = repr(interp, &remaining)?;
            format!(
                "{name_text} does not contain all of {not_found_text} in its call list, found {remaining_text} instead"
            )
        };
        return Err(assertion_from(interp, msg, cause)?);
    }
    Ok(Value::none())
}

pub(super) fn assert_has_calls(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "NonCallableMock.assert_has_calls",
        &["self", "calls", "any_order"],
    )
    .defaults(1);
    let b = bind(&SIG, args)?;
    assert_has(
        interp,
        &b.req(0),
        &b.req(1),
        &b.or(2, || Value::bool_(false)),
        false,
    )
}

/// Shared body of `assert_any_call` / `assert_any_await`.
pub(super) fn assert_any(
    interp: &mut Interpreter,
    this: &Value,
    pos: Vec<Value>,
    kw: Vec<(String, Value)>,
    list_name: &str,
    what: &str,
) -> Result<Value> {
    let st = state()?;
    let expected_call = call_two(&st, &pos, &kw)?;
    let expected = matcher_via(interp, this, &expected_call)?;
    let cause = if is_exception_instance(&expected) {
        expected.clone()
    } else {
        Value::none()
    };
    let source = getattr(interp, this, list_name)?;
    let mut actual = Vec::new();
    for c in to_vec(interp, &source)? {
        actual.push(matcher_via(interp, this, &c)?);
    }
    if !cause.is_none() || !super::call::any_comparer_contains_items(interp, &actual, &expected)? {
        let args_val = Value::tuple(pos);
        let kwargs_val = super::support::dict_from(&kw)?;
        let expected_string = format_sig_via(interp, this, args_val, kwargs_val)?;
        return Err(assertion_from(
            interp,
            format!("{expected_string} {what} not found"),
            cause,
        )?);
    }
    Ok(Value::none())
}

pub(super) fn assert_any_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("NonCallableMock.assert_any_call", args)?;
    assert_any(interp, &this, pos, kw, "call_args_list", "call")
}

// ---------------------------------------------------------------------------
// _get_child_mock / _calls_repr
// ---------------------------------------------------------------------------

/// `NonCallableMock._get_child_mock(self, /, **kw)`.
pub(super) fn get_child_mock(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("NonCallableMock._get_child_mock", args)?;
    if !pos.is_empty() {
        return Err(super::support::type_error(format!(
            "NonCallableMock._get_child_mock() takes 1 positional argument but {} were given",
            pos.len() + 1
        )));
    }
    let st = state()?;
    let sealed = attr(interp, &this, "_mock_sealed")?;
    if truthy(interp, &sealed)? {
        let attribute = match kw.iter().find(|(k, _)| k == "name") {
            Some((_, name)) => format!(".{}", to_str(interp, name)?),
            None => "()".to_string(),
        };
        let mock_name = format!("{}{attribute}", extract_mock_name(interp, &this)?);
        return Err(attribute_error(mock_name));
    }

    let new_name = kw
        .iter()
        .find(|(k, _)| k == "_new_name")
        .map(|(_, v)| v.clone())
        .unwrap_or_else(Value::none);
    let spec_asyncs = dict_get(&this, "_spec_asyncs")
        .ok_or_else(|| PyError::named("KeyError", "_spec_asyncs".to_string()))?;
    if contains(interp, &new_name, &spec_asyncs)? {
        return call_kw(interp, &cls_value(&st.async_mock), &[], &kw);
    }

    let new_name_text = str_of(&new_name);
    let ty = type_rc(&this).ok_or_else(|| PyError::runtime("mock without a class".into()))?;
    let klass = if class_is_subclass_of(&ty, &st.magic_mock)
        && new_name_text
            .as_deref()
            .is_some_and(|n| ASYNC_METHOD_MAGICS.contains(&n))
    {
        // Any asynchronous magic becomes an AsyncMock
        cls_value(&st.async_mock)
    } else if class_is_subclass_of(&ty, &st.async_mock_mixin) {
        let sync_magic = new_name_text
            .as_deref()
            .is_some_and(|n| ALL_SYNC_MAGICS.contains(&n));
        let in_methods = if sync_magic {
            false
        } else {
            let methods = attr(interp, &this, "_mock_methods")?;
            truthy(interp, &methods)? && contains(interp, &new_name, &methods)?
        };
        if sync_magic || in_methods {
            // Any synchronous method on AsyncMock becomes a MagicMock
            cls_value(&st.magic_mock)
        } else {
            cls_value(&st.async_mock)
        }
    } else if !class_is_subclass_of(&ty, &st.callable_mixin) {
        if class_is_subclass_of(&ty, &st.non_callable_magic_mock) {
            cls_value(&st.magic_mock)
        } else if class_is_subclass_of(&ty, &st.non_callable_mock) {
            cls_value(&st.mock)
        } else {
            return Err(PyError::named(
                "UnboundLocalError",
                "cannot access local variable 'klass' where it is not associated with a value"
                    .to_string(),
            ));
        }
    } else {
        cls_value(&mro_second(&this).ok_or_else(|| PyError::runtime("bad mock mro".into()))?)
    };
    call_kw(interp, &klass, &[], &kw)
}

/// `NonCallableMock._calls_repr(self, prefix="Calls")`.
pub(super) fn calls_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("NonCallableMock._calls_repr", &["self", "prefix"]).defaults(1);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let prefix = match b.get(1) {
        Some(p) => to_str(interp, &p)?,
        None => "Calls".to_string(),
    };
    let calls = getattr(interp, &this, "mock_calls")?;
    if !truthy(interp, &calls)? {
        return Ok(Value::string(""));
    }
    let text = safe_repr(interp, &calls)?;
    Ok(Value::string(format!("\n{prefix}: {text}.")))
}

/// `unittest.util.safe_repr(obj)`.
fn safe_repr(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    match try_except(interp, "Exception", |interp| repr(interp, obj))? {
        Ok(text) => Ok(text),
        Err(_) => {
            let text = builtin(interp, "object.__repr__", std::slice::from_ref(obj))?;
            to_str(interp, &text)
        }
    }
}

// ---------------------------------------------------------------------------
// CallableMixin
// ---------------------------------------------------------------------------

/// `CallableMixin.__init__`.
pub(super) fn callable_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "CallableMixin.__init__",
        &[
            "self",
            "spec",
            "side_effect",
            "return_value",
            "wraps",
            "name",
            "spec_set",
            "parent",
            "_spec_state",
            "_new_name",
            "_new_parent",
        ],
    )
    .defaults(10)
    .varkw();
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let st = state()?;
    dict_set(&this, "_mock_return_value", b.or(3, || st.default.clone()));
    super_init(
        interp,
        &st.callable_mixin,
        &this,
        &[
            b.or_none(1),
            b.or_none(4),
            b.or_none(5),
            b.or_none(6),
            b.or_none(7),
            b.or_none(8),
            b.or(9, || Value::string("")),
            b.or_none(10),
        ],
        &b.kwargs,
    )?;
    setattr(interp, &this, "side_effect", b.or_none(2))?;
    Ok(Value::none())
}

/// `CallableMixin._mock_check_sig(self, /, *args, **kwargs)`: a no-op stub.
pub(super) fn mock_check_sig(args: &[ExpandedCallArg]) -> Result<Value> {
    self_and_rest("CallableMixin._mock_check_sig", args)?;
    Ok(Value::none())
}

/// Whether `type(this).<name>` is still this module's native default
/// `CallableMixin.<name>` (so it can be run without attribute dispatch).
fn is_default_hook(this: &Value, name: &str) -> bool {
    if dict_has(this, name) {
        return false;
    }
    let Some(ty) = type_rc(this) else {
        return false;
    };
    match crate::interpreter::lookup_class_attr(&ty, name) {
        Some(value) => match value.kind() {
            ValueKind::BuiltinFunction(registered) => {
                registered.strip_prefix("unittest.mock.CallableMixin.") == Some(name)
            }
            _ => false,
        },
        None => false,
    }
}

/// `CallableMixin.__call__(self, /, *args, **kwargs)`.
pub(super) fn callable_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("CallableMixin.__call__", args)?;
    // can't use self in-case a function / method we are mocking uses self
    // in the signature
    if !is_default_hook(&this, "_mock_check_sig") {
        call_method(interp, &this, "_mock_check_sig", &pos, &kw)?;
    }
    if is_default_hook(&this, "_increment_mock_call") {
        increment_mock_call(interp, &this, &pos, &kw)?;
    } else {
        call_method(interp, &this, "_increment_mock_call", &pos, &kw)?;
    }
    if is_default_hook(&this, "_mock_call") && is_default_hook(&this, "_execute_mock_call") {
        return execute_mock_call(interp, &this, &pos, &kw);
    }
    call_method(interp, &this, "_mock_call", &pos, &kw)
}

/// `CallableMixin._mock_call(self, /, *args, **kwargs)`.
pub(super) fn mock_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("CallableMixin._mock_call", args)?;
    call_method(interp, &this, "_execute_mock_call", &pos, &kw)
}

pub(super) fn increment_mock_call_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("CallableMixin._increment_mock_call", args)?;
    increment_mock_call(interp, &this, &pos, &kw)?;
    Ok(Value::none())
}

/// Append `_call` to `owner.<list_name>`.
fn append_to(interp: &mut Interpreter, owner: &Value, list_name: &str, call_: Value) -> Result<()> {
    let list = getattr(interp, owner, list_name)?;
    method0(interp, &list, "append", &[call_]).map(|_| ())
}

/// `CallableMixin._increment_mock_call(self, /, *args, **kwargs)`.
pub(super) fn increment_mock_call(
    interp: &mut Interpreter,
    this: &Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<()> {
    let st = state()?;
    setattr(interp, this, "called", Value::bool_(true))?;
    let count = getattr(interp, this, "call_count")?;
    let count = interp.eval_binary(count, crate::ast::BinaryOp::Add, Value::int(1))?;
    setattr(interp, this, "call_count", count)?;

    // handle call_args
    // needs to be set here so assertions on call arguments pass before
    // execution in the case of awaited calls
    let call_ = call_two(&st, pos, kw)?;
    setattr(interp, this, "call_args", call_.clone())?;
    append_to(interp, this, "call_args_list", call_)?;

    // initial stuff for method_calls:
    let mut do_method_calls = !attr(interp, this, "_mock_parent")?.is_none();
    let mut method_call_name = attr(interp, this, "_mock_name")?;

    // initial stuff for mock_calls:
    let mut mock_call_name = attr(interp, this, "_mock_new_name")?;
    let mut is_a_call = str_of(&mock_call_name).is_some_and(|n| n == "()");
    let empty = super::call::call_three(&st, Value::string(""), pos, kw)?;
    append_to(interp, this, "mock_calls", empty)?;

    // follow up the chain of mocks:
    let mut new_parent = attr(interp, this, "_mock_new_parent")?;
    while !new_parent.is_none() {
        // handle method_calls:
        if do_method_calls {
            let entry = super::call::call_three(&st, method_call_name.clone(), pos, kw)?;
            append_to(interp, &new_parent, "method_calls", entry)?;
            do_method_calls = !attr(interp, &new_parent, "_mock_parent")?.is_none();
            if do_method_calls {
                let parent_name = attr(interp, &new_parent, "_mock_name")?;
                let joined = interp.eval_binary(
                    parent_name,
                    crate::ast::BinaryOp::Add,
                    Value::string("."),
                )?;
                method_call_name =
                    interp.eval_binary(joined, crate::ast::BinaryOp::Add, method_call_name)?;
            }
        }

        // handle mock_calls:
        let this_mock_call = super::call::call_three(&st, mock_call_name.clone(), pos, kw)?;
        append_to(interp, &new_parent, "mock_calls", this_mock_call)?;

        let parent_new_name = attr(interp, &new_parent, "_mock_new_name")?;
        if truthy(interp, &parent_new_name)? {
            let dot = if is_a_call { "" } else { "." };
            is_a_call = str_of(&parent_new_name).is_some_and(|n| n == "()");
            let joined = interp.eval_binary(
                parent_new_name,
                crate::ast::BinaryOp::Add,
                Value::string(dot),
            )?;
            mock_call_name =
                interp.eval_binary(joined, crate::ast::BinaryOp::Add, mock_call_name)?;
        }

        // follow the parental chain:
        new_parent = attr(interp, &new_parent, "_mock_new_parent")?;
    }
    Ok(())
}

pub(super) fn execute_mock_call_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("CallableMixin._execute_mock_call", args)?;
    execute_mock_call(interp, &this, &pos, &kw)
}

/// `CallableMixin._execute_mock_call(self, /, *args, **kwargs)`.
pub(super) fn execute_mock_call(
    interp: &mut Interpreter,
    this: &Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    // separate from _increment_mock_call so that awaited functions are
    // executed separately from their call, also AsyncMock overrides this method
    let effect = getattr(interp, this, "side_effect")?;
    if !effect.is_none() {
        let result = if is_exception(&effect) {
            return Err(raise_value(interp, &effect)?);
        } else if !callable(interp, &effect)? {
            let result = builtin(interp, "next", &[effect])?;
            if is_exception(&result) {
                return Err(raise_value(interp, &result)?);
            }
            result
        } else {
            call_kw(interp, &effect, pos, kw)?
        };
        if !is_default(&result)? {
            return Ok(result);
        }
    }

    let ret = attr(interp, this, "_mock_return_value")?;
    if !is_default(&ret)? {
        return getattr(interp, this, "return_value");
    }

    let delegate = attr(interp, this, "_mock_delegate")?;
    if truthy(interp, &delegate)? {
        let delegated = getattr(interp, &delegate, "return_value")?;
        if !is_default(&delegated)? {
            return getattr(interp, this, "return_value");
        }
    }

    let wraps = attr(interp, this, "_mock_wraps")?;
    if !wraps.is_none() {
        return call_kw(interp, &wraps, pos, kw);
    }

    getattr(interp, this, "return_value")
}
