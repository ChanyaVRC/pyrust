//! `create_autospec` and its signature plumbing (`_get_signature_object`,
//! `_check_signature`, `_set_signature`, `_setup_func`, `_must_skip`,
//! `_copy_func_details`), plus `seal`, `PropertyMock` and
//! `_check_spec_arg_typos`.

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::call::new_call_list;
use super::functions::{Closure, make_function};
use super::helpers::{
    callable, instance_callable, is_async_func, is_function_type, is_instance_mock, is_list,
    is_magic, iscoroutinefunction,
};
use super::support::{
    Sig, attr, bind, builtin, call, call_kw, cls_value, getattr, getattr_opt, hasattr, import_attr,
    invalid_spec, isinstance, method0, repr, runtime_error, self_and_rest, setattr, split_args,
    state, to_str, to_vec, truthy, try_except,
};

/// `isinstance(value, type)`.
fn is_type_instance(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let type_cls = import_attr(interp, "builtins", "type")?;
    isinstance(interp, value, &type_cls)
}

/// `_get_signature_object(func, as_instance, eat_self)`: the reduced function
/// and its `inspect.Signature`, or `None`.
pub(super) fn get_signature_object(
    interp: &mut Interpreter,
    func: &Value,
    as_instance: &Value,
    eat_self: &Value,
) -> Result<Option<(Value, Value)>> {
    let mut func = func.clone();
    let mut eat_self = truthy(interp, eat_self)?;
    let classmethod = import_attr(interp, "builtins", "classmethod")?;
    let staticmethod = import_attr(interp, "builtins", "staticmethod")?;
    if is_type_instance(interp, &func)? && !truthy(interp, as_instance)? {
        // If it's a type and should be modelled as a type, use __init__.
        func = getattr(interp, &func, "__init__")?;
        // Skip the `self` argument in __init__
        eat_self = true;
    } else if isinstance(interp, &func, &classmethod)? || isinstance(interp, &func, &staticmethod)?
    {
        if isinstance(interp, &func, &classmethod)? {
            // Skip the `cls` argument of a class method
            eat_self = true;
        }
        // Use the original decorated method to extract the correct function signature
        func = getattr(interp, &func, "__func__")?;
    } else if !is_function_type(interp, &func)? {
        // If we really want to model an instance of the passed type,
        // __call__ should be looked up, not __init__.
        match try_except(interp, "AttributeError", |interp| {
            getattr(interp, &func, "__call__")
        })? {
            Ok(call_fn) => func = call_fn,
            Err(_) => return Ok(None),
        }
    }
    let sig_func = if eat_self {
        let partial = import_attr(interp, "functools", "partial")?;
        call(interp, &partial, &[func.clone(), Value::none()])?
    } else {
        func.clone()
    };
    let signature = import_attr(interp, "inspect", "signature")?;
    match try_except(interp, "ValueError", |interp| {
        call(interp, &signature, &[sig_func])
    })? {
        Ok(sig) => Ok(Some((func, sig))),
        Err(_) => Ok(None),
    }
}

pub(super) fn get_signature_object_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "_get_signature_object",
        &["func", "as_instance", "eat_self"],
    );
    let b = bind(&SIG, args)?;
    Ok(
        match get_signature_object(interp, &b.req(0), &b.req(1), &b.req(2))? {
            Some((func, sig)) => Value::tuple(vec![func, sig]),
            None => Value::none(),
        },
    )
}

const FUNC_DETAILS: &[&str] = &[
    "__name__",
    "__doc__",
    "__text_signature__",
    "__module__",
    "__defaults__",
    "__kwdefaults__",
];

/// `_copy_func_details(func, funcopy)`.
pub(super) fn copy_func_details(
    interp: &mut Interpreter,
    func: &Value,
    funcopy: &Value,
) -> Result<()> {
    // we explicitly don't copy func.__dict__ into this copy as it would
    // expose original attributes that should be mocked
    for attribute in FUNC_DETAILS {
        let copied = try_except(interp, "AttributeError", |interp| {
            let value = getattr(interp, func, attribute)?;
            setattr(interp, funcopy, attribute, value)
        })?;
        let _ = copied;
    }
    Ok(())
}

pub(super) fn copy_func_details_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_copy_func_details", &["func", "funcopy"]);
    let b = bind(&SIG, args)?;
    copy_func_details(interp, &b.req(0), &b.req(1))?;
    Ok(Value::none())
}

/// `checksig(self, /, *args, **kwargs)` / `checksig(*args, **kwargs)`.
pub(super) fn checksig_call(
    interp: &mut Interpreter,
    sig: &Value,
    has_self: bool,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (mut pos, kw) = split_args(args);
    if has_self {
        if pos.is_empty() {
            return Err(super::support::type_error(
                "_check_signature.<locals>.checksig() missing 1 required positional argument: 'self'",
            ));
        }
        pos.remove(0);
    }
    let bind_fn = getattr(interp, sig, "bind")?;
    call_kw(interp, &bind_fn, &pos, &kw)?;
    Ok(Value::none())
}

/// `_check_signature(func, mock, skipfirst, instance=False)`.
pub(super) fn check_signature(
    interp: &mut Interpreter,
    func: &Value,
    mock: &Value,
    skipfirst: &Value,
    instance: &Value,
) -> Result<()> {
    let Some((func, sig)) = get_signature_object(interp, func, instance, skipfirst)? else {
        return Ok(());
    };
    let checksig = make_function(
        Closure::CheckSig {
            sig: sig.clone(),
            has_self: true,
        },
        "checksig",
        "_check_signature.<locals>.checksig",
    )?;
    copy_func_details(interp, &func, &checksig)?;
    let ty = crate::interpreter::value_class(mock);
    setattr(interp, &ty, "_mock_check_sig", checksig)?;
    setattr(interp, &ty, "__signature__", sig)?;
    Ok(())
}

pub(super) fn check_signature_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "_check_signature",
        &["func", "mock", "skipfirst", "instance"],
    )
    .defaults(1);
    let b = bind(&SIG, args)?;
    check_signature(
        interp,
        &b.req(0),
        &b.req(1),
        &b.req(2),
        &b.or(3, || Value::bool_(false)),
    )?;
    Ok(Value::none())
}

/// Whether `name` is a valid Python identifier (`str.isidentifier`).
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_alphanumeric())
}

/// `_set_signature(mock, original, instance=False)`: a function with
/// signature `(*args, **kwargs)` that checks the original's signature and
/// delegates to `mock`.
pub(super) fn set_signature(
    interp: &mut Interpreter,
    mock: &Value,
    original: &Value,
    instance: &Value,
) -> Result<Value> {
    let skipfirst = Value::bool_(is_type_instance(interp, original)?);
    let Some((func, sig)) = get_signature_object(interp, original, instance, &skipfirst)? else {
        return Ok(mock.clone());
    };
    let checksig = make_function(
        Closure::CheckSig {
            sig: sig.clone(),
            has_self: false,
        },
        "checksig",
        "_set_signature.<locals>.checksig",
    )?;
    copy_func_details(interp, &func, &checksig)?;

    let name_val = getattr(interp, original, "__name__")?;
    let mut name = to_str(interp, &name_val)?;
    if !is_identifier(&name) {
        name = "funcopy".to_string();
    }
    let funcopy = make_function(
        Closure::FuncCopy {
            checksig,
            mock: mock.clone(),
        },
        &name,
        &name,
    )?;
    super::functions::set_meta(&funcopy, "__module__", Value::none())?;
    setup_func(interp, &funcopy, mock, &sig)?;
    Ok(funcopy)
}

pub(super) fn set_signature_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_set_signature", &["mock", "original", "instance"]).defaults(1);
    let b = bind(&SIG, args)?;
    set_signature(
        interp,
        &b.req(0),
        &b.req(1),
        &b.or(2, || Value::bool_(false)),
    )
}

const DELEGATED_ASSERTS: &[&str] = &[
    "assert_called_with",
    "assert_called_once_with",
    "assert_has_calls",
    "assert_any_call",
];

const DELEGATED_ASSERTS_TAIL: &[&str] =
    &["assert_called", "assert_not_called", "assert_called_once"];

fn delegate(mock: &Value, method: &'static str) -> Result<Value> {
    make_function(
        Closure::MockDelegate {
            mock: mock.clone(),
            method,
        },
        method,
        &format!("_setup_func.<locals>.{method}"),
    )
}

/// `_setup_func(funcopy, mock, sig)`.
pub(super) fn setup_func(
    interp: &mut Interpreter,
    funcopy: &Value,
    mock: &Value,
    sig: &Value,
) -> Result<()> {
    let st = state()?;
    setattr(interp, funcopy, "mock", mock.clone())?;

    let reset = make_function(
        Closure::FuncCopyReset {
            funcopy: funcopy.clone(),
            mock: mock.clone(),
        },
        "reset_mock",
        "_setup_func.<locals>.reset_mock",
    )?;

    setattr(interp, funcopy, "called", Value::bool_(false))?;
    setattr(interp, funcopy, "call_count", Value::int(0))?;
    setattr(interp, funcopy, "call_args", Value::none())?;
    setattr(
        interp,
        funcopy,
        "call_args_list",
        new_call_list(&st, Vec::new()),
    )?;
    setattr(
        interp,
        funcopy,
        "method_calls",
        new_call_list(&st, Vec::new()),
    )?;
    setattr(
        interp,
        funcopy,
        "mock_calls",
        new_call_list(&st, Vec::new()),
    )?;

    let return_value = getattr(interp, mock, "return_value")?;
    setattr(interp, funcopy, "return_value", return_value)?;
    let side_effect = getattr(interp, mock, "side_effect")?;
    setattr(interp, funcopy, "side_effect", side_effect)?;
    let children = attr(interp, mock, "_mock_children")?;
    setattr(interp, funcopy, "_mock_children", children)?;

    for method in DELEGATED_ASSERTS {
        let f = delegate(mock, method)?;
        setattr(interp, funcopy, method, f)?;
    }
    setattr(interp, funcopy, "reset_mock", reset)?;
    for method in DELEGATED_ASSERTS_TAIL {
        let f = delegate(mock, method)?;
        setattr(interp, funcopy, method, f)?;
    }
    setattr(interp, funcopy, "__signature__", sig.clone())?;

    setattr(interp, mock, "_mock_delegate", funcopy.clone())?;
    Ok(())
}

pub(super) fn setup_func_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_setup_func", &["funcopy", "mock", "sig"]);
    let b = bind(&SIG, args)?;
    setup_func(interp, &b.req(0), &b.req(1), &b.req(2))?;
    Ok(Value::none())
}

/// `_setup_func.<locals>.reset_mock()`.
pub(super) fn funcopy_reset(
    interp: &mut Interpreter,
    funcopy: &Value,
    mock: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_setup_func.<locals>.reset_mock", &[]);
    bind(&SIG, args)?;
    let st = state()?;
    setattr(
        interp,
        funcopy,
        "method_calls",
        new_call_list(&st, Vec::new()),
    )?;
    setattr(
        interp,
        funcopy,
        "mock_calls",
        new_call_list(&st, Vec::new()),
    )?;
    method0(interp, mock, "reset_mock", &[])?;
    let ret = getattr(interp, funcopy, "return_value")?;
    if is_instance_mock(&st, &ret) && !ret.is_identical_to(mock) {
        method0(interp, &ret, "reset_mock", &[])?;
    }
    Ok(Value::none())
}

/// `_check_spec_arg_typos(kwargs_to_check)`.
pub(super) fn check_spec_arg_typos(
    interp: &mut Interpreter,
    kwargs: &[(String, Value)],
) -> Result<()> {
    for typo in ["autospect", "auto_spec", "set_spec"] {
        if kwargs.iter().any(|(k, _)| k == typo) {
            let text = repr(interp, &Value::string(typo))?;
            return Err(runtime_error(format!(
                "{text} might be a typo; use unsafe=True if this is intended"
            )));
        }
    }
    Ok(())
}

pub(super) fn check_spec_arg_typos_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_check_spec_arg_typos", &["kwargs_to_check"]);
    let b = bind(&SIG, args)?;
    let kwargs = b.req(0);
    for typo in ["autospect", "auto_spec", "set_spec"] {
        if super::support::contains(interp, &Value::string(typo), &kwargs)? {
            let text = repr(interp, &Value::string(typo))?;
            return Err(runtime_error(format!(
                "{text} might be a typo; use unsafe=True if this is intended"
            )));
        }
    }
    Ok(Value::none())
}

/// `_must_skip(spec, entry, is_type)`: whether to skip the first argument
/// of `spec`'s `entry` attribute.
pub(super) fn must_skip(
    interp: &mut Interpreter,
    spec: &Value,
    entry: &str,
    is_type: bool,
) -> Result<bool> {
    let mut spec = spec.clone();
    if !is_type_instance(interp, &spec)? {
        let dict = getattr_opt(interp, &spec, "__dict__")?.unwrap_or_else(super::support::new_dict);
        if super::support::contains(interp, &Value::string(entry), &dict)? {
            // instance attribute - shouldn't skip
            return Ok(false);
        }
        spec = getattr(interp, &spec, "__class__")?;
    }
    let st = state()?;
    let classmethod = import_attr(interp, "builtins", "classmethod")?;
    let staticmethod = import_attr(interp, "builtins", "staticmethod")?;
    let mro = getattr(interp, &spec, "__mro__")?;
    for klass in to_vec(interp, &mro)? {
        let dict = getattr(interp, &klass, "__dict__")?;
        let result = method0(
            interp,
            &dict,
            "get",
            &[Value::string(entry), st.default.clone()],
        )?;
        if result.is_identical_to(&st.default) {
            continue;
        }
        if isinstance(interp, &result, &staticmethod)? || isinstance(interp, &result, &classmethod)?
        {
            return Ok(false);
        } else if is_function_type(interp, &result)? {
            // Normal method => skip if looked up on type
            // (if looked up on instance, self is already skipped)
            return Ok(is_type);
        } else {
            return Ok(false);
        }
    }
    // function is a dynamically provided attribute
    Ok(is_type)
}

pub(super) fn must_skip_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_must_skip", &["spec", "entry", "is_type"]);
    let b = bind(&SIG, args)?;
    let entry = to_str(interp, &b.req(1))?;
    let is_type = truthy(interp, &b.req(2))?;
    Ok(Value::bool_(must_skip(interp, &b.req(0), &entry, is_type)?))
}

// ---------------------------------------------------------------------------
// create_autospec
// ---------------------------------------------------------------------------

const CREATE_AUTOSPEC_SIG: Sig = Sig::new(
    "create_autospec",
    &["spec", "spec_set", "instance", "_parent", "_name"],
)
.defaults(4)
.kwonly(&["unsafe"])
.varkw();

/// `create_autospec(spec, spec_set=False, instance=False, _parent=None, _name=None, *, unsafe=False, **kwargs)`.
pub(super) fn create_autospec_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let b = bind(&CREATE_AUTOSPEC_SIG, args)?;
    let unsafe_ = b.or(5, || Value::bool_(false));
    let unsafe_ = truthy(interp, &unsafe_)?;
    create_autospec(
        interp,
        b.req(0),
        b.or(1, || Value::bool_(false)),
        b.or(2, || Value::bool_(false)),
        b.or_none(3),
        b.or_none(4),
        unsafe_,
        &b.kwargs,
    )
}

/// Native `create_autospec`.
#[allow(clippy::too_many_arguments)]
pub(super) fn create_autospec(
    interp: &mut Interpreter,
    mut spec: Value,
    spec_set: Value,
    instance: Value,
    parent: Value,
    name: Value,
    unsafe_: bool,
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let st = state()?;
    if is_list(&spec) {
        // can't pass a list instance to the mock constructor as it will be
        // interpreted as a list of strings
        spec = crate::interpreter::value_class(&spec);
    }

    let is_type = is_type_instance(interp, &spec)?;
    if is_instance_mock(&st, &spec) {
        let text = repr(interp, &spec)?;
        return Err(invalid_spec(
            interp,
            format!("Cannot autospec a Mock object. [object={text}]"),
        )?);
    }
    let is_async = is_async_func(interp, &spec)?;
    let spec_set_truthy = truthy(interp, &spec_set)?;
    let instance_truthy = truthy(interp, &instance)?;
    let mut class_kwargs: Vec<(String, Value)> = if spec_set_truthy {
        vec![("spec_set".to_string(), spec.clone())]
    } else if spec.is_none() {
        // None we mock with a normal mock without a spec
        Vec::new()
    } else {
        vec![("spec".to_string(), spec.clone())]
    };
    if !class_kwargs.is_empty() && instance_truthy {
        class_kwargs.push(("_spec_as_instance".to_string(), Value::bool_(true)));
    }
    if !unsafe_ {
        check_spec_arg_typos(interp, kwargs)?;
    }
    for (k, v) in kwargs {
        match class_kwargs.iter_mut().find(|(ck, _)| ck == k) {
            Some(slot) => slot.1 = v.clone(),
            None => class_kwargs.push((k.clone(), v.clone())),
        }
    }

    let mut klass = cls_value(&st.magic_mock);
    let isdatadescriptor = import_attr(interp, "inspect", "isdatadescriptor")?;
    let is_data_descriptor = call(interp, &isdatadescriptor, std::slice::from_ref(&spec))?;
    if truthy(interp, &is_data_descriptor)? {
        // descriptors don't have a spec
        // because we don't know what type they return
        class_kwargs.clear();
    } else if is_async {
        if instance_truthy {
            return Err(runtime_error(
                "Instance can not be True when create_autospec is mocking an async function",
            ));
        }
        klass = cls_value(&st.async_mock);
    } else if !callable(interp, &spec)?
        || (is_type && instance_truthy && !instance_callable(interp, &spec)?)
    {
        klass = cls_value(&st.non_callable_magic_mock);
    }

    let mut name = name;
    if let Some(pos) = class_kwargs.iter().position(|(k, _)| k == "name") {
        name = class_kwargs.remove(pos).1;
    }
    let new_name = if parent.is_none() {
        // for a top level object no _new_name should be set
        Value::string("")
    } else {
        name.clone()
    };

    let mut ctor_kwargs = vec![
        ("parent".to_string(), parent.clone()),
        ("_new_parent".to_string(), parent.clone()),
        ("_new_name".to_string(), new_name),
        ("name".to_string(), name.clone()),
    ];
    for (k, v) in &class_kwargs {
        if ctor_kwargs.iter().any(|(ck, _)| ck == k) {
            let klass_name = super::support::class_name(interp, &klass)?;
            return Err(super::support::type_error(format!(
                "{klass_name}() got multiple values for keyword argument '{k}'"
            )));
        }
        ctor_kwargs.push((k.clone(), v.clone()));
    }
    let mut mock = call_kw(interp, &klass, &[], &ctor_kwargs)?;

    let spec_is_function = is_function_type(interp, &spec)?;
    if spec_is_function {
        // should only happen at the top level because we don't
        // recurse for functions
        mock = set_signature(interp, &mock, &spec, &Value::bool_(false))?;
        if is_async {
            super::async_mock::setup_async_mock(interp, &mock)?;
        }
    } else {
        check_signature(interp, &spec, &mock, &Value::bool_(is_type), &instance)?;
    }

    if !parent.is_none() && !instance_truthy {
        let kids = attr(interp, &parent, "_mock_children")?;
        method0(interp, &kids, "__setitem__", &[name.clone(), mock.clone()])?;
    }

    let wrapped = kwargs
        .iter()
        .find(|(k, _)| k == "wraps")
        .map(|(_, v)| v.clone())
        .unwrap_or_else(Value::none);

    if is_type && !instance_truthy && !kwargs.iter().any(|(k, _)| k == "return_value") {
        let ret = create_autospec(
            interp,
            spec.clone(),
            spec_set.clone(),
            Value::bool_(true),
            mock.clone(),
            Value::string("()"),
            false,
            &[("wraps".to_string(), wrapped.clone())],
        )?;
        setattr(interp, &mock, "return_value", ret)?;
    }

    let entries = builtin(interp, "dir", std::slice::from_ref(&spec))?;
    for entry_val in to_vec(interp, &entries)? {
        let entry = to_str(interp, &entry_val)?;
        if is_magic(&entry) {
            // MagicMock already does the useful magic methods for us
            continue;
        }
        let original = match try_except(interp, "AttributeError", |interp| {
            getattr(interp, &spec, &entry)
        })? {
            Ok(original) => original,
            Err(_) => continue,
        };

        let mut child_kwargs = vec![("spec".to_string(), original.clone())];
        // Wrap child attributes also.
        if truthy(interp, &wrapped)? && hasattr(interp, &wrapped, &entry)? {
            child_kwargs.push(("wraps".to_string(), original.clone()));
        }
        if spec_set_truthy {
            child_kwargs = vec![("spec_set".to_string(), original.clone())];
        }

        let new = if !is_function_type(interp, &original)? {
            let new = super::mock::new_spec_state(
                &st,
                original.clone(),
                spec_set.clone(),
                mock.clone(),
                entry_val.clone(),
                instance.clone(),
            );
            let kids = attr(interp, &mock, "_mock_children")?;
            method0(
                interp,
                &kids,
                "__setitem__",
                &[entry_val.clone(), new.clone()],
            )?;
            new
        } else {
            let mut child_parent = mock.clone();
            if spec_is_function {
                child_parent = getattr(interp, &mock, "mock")?;
            }
            let skipfirst = must_skip(interp, &spec, &entry, is_type)?;
            child_kwargs.push(("_eat_self".to_string(), Value::bool_(skipfirst)));
            let child_klass = if iscoroutinefunction(interp, &original)? {
                cls_value(&st.async_mock)
            } else {
                cls_value(&st.magic_mock)
            };
            let mut kw = vec![
                ("parent".to_string(), child_parent.clone()),
                ("name".to_string(), entry_val.clone()),
                ("_new_name".to_string(), entry_val.clone()),
                ("_new_parent".to_string(), child_parent),
            ];
            kw.extend(child_kwargs);
            let new = call_kw(interp, &child_klass, &[], &kw)?;
            let kids = attr(interp, &mock, "_mock_children")?;
            method0(
                interp,
                &kids,
                "__setitem__",
                &[entry_val.clone(), new.clone()],
            )?;
            let ret = call(interp, &child_klass, &[])?;
            setattr(interp, &new, "return_value", ret)?;
            check_signature(
                interp,
                &original,
                &new,
                &Value::bool_(skipfirst),
                &Value::bool_(false),
            )?;
            new
        };

        // so functions created with _set_signature become instance attributes,
        // *plus* their underlying mock exists in _mock_children of the parent
        // mock. Adding to _mock_children may be unnecessary where we are also
        // setting as an instance attribute?
        if is_function_type(interp, &new)? {
            setattr(interp, &mock, &entry, new)?;
        }
    }
    Ok(mock)
}

// ---------------------------------------------------------------------------
// seal / PropertyMock
// ---------------------------------------------------------------------------

/// `seal(mock)`: disable the automatic generation of child mocks.
pub(super) fn seal(interp: &mut Interpreter, mock: &Value) -> Result<()> {
    let st = state()?;
    setattr(interp, mock, "_mock_sealed", Value::bool_(true))?;
    let names = builtin(interp, "dir", std::slice::from_ref(mock))?;
    let ncm = cls_value(&st.non_callable_mock);
    for attr_name in to_vec(interp, &names)? {
        let name = to_str(interp, &attr_name)?;
        let m = match try_except(interp, "AttributeError", |interp| {
            getattr(interp, mock, &name)
        })? {
            Ok(m) => m,
            Err(_) => continue,
        };
        if !isinstance(interp, &m, &ncm)? {
            continue;
        }
        let kids = attr(interp, &m, "_mock_children")?;
        let child = method0(interp, &kids, "get", std::slice::from_ref(&attr_name))?;
        if super::support::type_is_subclass(&child, &st.spec_state_cls) {
            continue;
        }
        let new_parent = attr(interp, &m, "_mock_new_parent")?;
        if new_parent.is_identical_to(mock) {
            seal(interp, &m)?;
        }
    }
    Ok(())
}

pub(super) fn seal_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("seal", &["mock"]);
    let mock = bind(&SIG, args)?.req(0);
    seal(interp, &mock)?;
    Ok(Value::none())
}

/// `PropertyMock._get_child_mock(self, /, **kwargs)`.
pub(super) fn property_get_child_mock(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (_, pos, kw) = self_and_rest("PropertyMock._get_child_mock", args)?;
    if !pos.is_empty() {
        return Err(super::support::type_error(format!(
            "PropertyMock._get_child_mock() takes 1 positional argument but {} were given",
            pos.len() + 1
        )));
    }
    let st = state()?;
    call_kw(interp, &cls_value(&st.magic_mock), &[], &kw)
}

/// `PropertyMock.__get__(self, obj, obj_type=None)`: `self()`.
pub(super) fn property_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("PropertyMock.__get__", &["self", "obj", "obj_type"]).defaults(1);
    let this = bind(&SIG, args)?.req(0);
    call(interp, &this, &[])
}

/// `PropertyMock.__set__(self, obj, val)`: `self(val)`.
pub(super) fn property_set(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("PropertyMock.__set__", &["self", "obj", "val"]);
    let b = bind(&SIG, args)?;
    call(interp, &b.req(0), &[b.req(2)])?;
    Ok(Value::none())
}
