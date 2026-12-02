//! The patchers: `_patch` (`patch`, `patch.object`, `patch.multiple`),
//! `_patch_dict` (`patch.dict`), `patch.stopall`, and the `patched` /
//! `_inner` decorator wrappers (sync and async).

use crate::builtin_modules::contextlib::coroutine::{Flow, coroutine};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_class};
use crate::value::Value;

use super::functions::{Closure, make_function};
use super::helpers::{instance_callable, is_async_obj, is_instance_mock, is_list};
use super::support::{
    CallParts, Sig, attr, bind, builtin, call, call_kw, call_method, cls_value, contains, delattr,
    dict_from, dict_get, exception_value, getattr, getattr_opt, hasattr, import_attr, invalid_spec,
    is_callable, is_default, isinstance, issubclass, method0, new_dict, repr, setattr, split_args,
    state, str_of, to_str, to_vec, truthy, try_except, type_error, value_error,
};

// ---------------------------------------------------------------------------
// `with` statement helpers
// ---------------------------------------------------------------------------

/// `(type(exc), exc, exc.__traceback__)` for a raised error.
fn exc_info(interp: &mut Interpreter, error: &PyError) -> Result<[Value; 3]> {
    let exc = exception_value(interp, error)?;
    let tb = getattr_opt(interp, &exc, "__traceback__")?.unwrap_or_else(Value::none);
    Ok([value_class(&exc), exc, tb])
}

/// `with cm as entered: return body(entered)`.
fn with_cm(
    interp: &mut Interpreter,
    cm: &Value,
    body: impl FnOnce(&mut Interpreter, Value) -> Result<Value>,
) -> Result<Value> {
    let enter = getattr(interp, cm, "__enter__")?;
    let exit = getattr(interp, cm, "__exit__")?;
    let entered = call(interp, &enter, &[])?;
    match body(interp, entered) {
        Ok(value) => {
            call(
                interp,
                &exit,
                &[Value::none(), Value::none(), Value::none()],
            )?;
            Ok(value)
        }
        Err(error) => {
            let info = exc_info(interp, &error)?;
            let suppressed = call(interp, &exit, &info)?;
            if truthy(interp, &suppressed)? {
                Ok(Value::none())
            } else {
                Err(error)
            }
        }
    }
}

/// `functools.update_wrapper(wrapper, wrapped)` (`@wraps(wrapped)`).
fn update_wrapper(interp: &mut Interpreter, wrapper: &Value, wrapped: &Value) -> Result<()> {
    let f = import_attr(interp, "functools", "update_wrapper")?;
    call(interp, &f, &[wrapper.clone(), wrapped.clone()])?;
    Ok(())
}

/// `patch.TEST_PREFIX`.
fn test_prefix(interp: &mut Interpreter) -> Result<String> {
    let patch = super::support::global("patch")?;
    let prefix = getattr(interp, &patch, "TEST_PREFIX")?;
    to_str(interp, &prefix)
}

/// `_patch._active_patches` (looked up through the class, as CPython does).
fn active_patches(interp: &mut Interpreter) -> Result<Value> {
    let st = state()?;
    getattr(interp, &cls_value(&st.patch_cls), "_active_patches")
}

// ---------------------------------------------------------------------------
// _patch
// ---------------------------------------------------------------------------

/// `_patch.__init__(self, getter, attribute, new, spec, create, spec_set, autospec, new_callable, kwargs, *, unsafe=False)`.
pub(super) fn patch_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "_patch.__init__",
        &[
            "self",
            "getter",
            "attribute",
            "new",
            "spec",
            "create",
            "spec_set",
            "autospec",
            "new_callable",
            "kwargs",
        ],
    )
    .kwonly(&["unsafe"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let attribute = b.req(2);
    let new = b.req(3);
    let spec = b.req(4);
    let spec_set = b.req(6);
    let autospec = b.req(7);
    let new_callable = b.req(8);
    let kwargs = b.req(9);
    let unsafe_ = b.or(10, || Value::bool_(false));
    let st = state()?;

    if !new_callable.is_none() {
        if !is_default(&new)? {
            return Err(value_error("Cannot use 'new' and 'new_callable' together"));
        }
        if !autospec.is_none() {
            return Err(value_error(
                "Cannot use 'autospec' and 'new_callable' together",
            ));
        }
    }
    if !truthy(interp, &unsafe_)? {
        let check = super::support::global("_check_spec_arg_typos")?;
        call(interp, &check, std::slice::from_ref(&kwargs))?;
    }
    if is_instance_mock(&st, &spec) {
        let attr_text = repr(interp, &attribute)?;
        let spec_text = repr(interp, &spec)?;
        return Err(invalid_spec(
            interp,
            format!(
                "Cannot spec attr {attr_text} as the spec has already been mocked out. [spec={spec_text}]"
            ),
        )?);
    }
    if is_instance_mock(&st, &spec_set) {
        let attr_text = repr(interp, &attribute)?;
        let spec_text = repr(interp, &spec_set)?;
        return Err(invalid_spec(
            interp,
            format!(
                "Cannot spec attr {attr_text} as the spec_set target has already been mocked out. [spec_set={spec_text}]"
            ),
        )?);
    }

    setattr(interp, &this, "getter", b.req(1))?;
    setattr(interp, &this, "attribute", attribute)?;
    setattr(interp, &this, "new", new)?;
    setattr(interp, &this, "new_callable", new_callable)?;
    setattr(interp, &this, "spec", spec)?;
    setattr(interp, &this, "create", b.req(5))?;
    setattr(interp, &this, "has_local", Value::bool_(false))?;
    setattr(interp, &this, "spec_set", spec_set)?;
    setattr(interp, &this, "autospec", autospec)?;
    setattr(interp, &this, "kwargs", kwargs)?;
    setattr(
        interp,
        &this,
        "additional_patchers",
        Value::list(Vec::new()),
    )?;
    Ok(Value::none())
}

/// `_patch(getter, attribute, new, spec, create, spec_set, autospec, new_callable, kwargs, unsafe=...)`.
#[allow(clippy::too_many_arguments)]
fn new_patcher(
    interp: &mut Interpreter,
    getter: Value,
    attribute: Value,
    new: Value,
    spec: Value,
    create: Value,
    spec_set: Value,
    autospec: Value,
    new_callable: Value,
    kwargs: Value,
    unsafe_: Option<Value>,
) -> Result<Value> {
    let st = state()?;
    let kw = match unsafe_ {
        Some(u) => vec![("unsafe".to_string(), u)],
        None => Vec::new(),
    };
    call_kw(
        interp,
        &cls_value(&st.patch_cls),
        &[
            getter,
            attribute,
            new,
            spec,
            create,
            spec_set,
            autospec,
            new_callable,
            kwargs,
        ],
        &kw,
    )
}

/// `_patch.copy(self)`.
pub(super) fn patch_copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch.copy", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let mut fields = Vec::new();
    for name in [
        "getter",
        "attribute",
        "new",
        "spec",
        "create",
        "spec_set",
        "autospec",
        "new_callable",
        "kwargs",
    ] {
        fields.push(getattr(interp, &this, name)?);
    }
    let mut it = fields.into_iter();
    let mut next = || it.next().unwrap_or_else(Value::none);
    let patcher = new_patcher(
        interp,
        next(),
        next(),
        next(),
        next(),
        next(),
        next(),
        next(),
        next(),
        next(),
        None,
    )?;
    let attribute_name = getattr(interp, &this, "attribute_name")?;
    setattr(interp, &patcher, "attribute_name", attribute_name)?;
    let additional = getattr(interp, &this, "additional_patchers")?;
    let mut copies = Vec::new();
    for p in to_vec(interp, &additional)? {
        copies.push(method0(interp, &p, "copy", &[])?);
    }
    setattr(interp, &patcher, "additional_patchers", Value::list(copies))?;
    Ok(patcher)
}

/// `_patch.__call__(self, func)` / `_patch_dict.__call__(self, f)`.
pub(super) fn patcher_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    param: &'static str,
) -> Result<Value> {
    let sig = Sig::new(
        qualname,
        if param == "func" {
            &["self", "func"]
        } else {
            &["self", "f"]
        },
    );
    let b = bind(&sig, args)?;
    let this = b.req(0);
    let func = b.req(1);
    let type_cls = import_attr(interp, "builtins", "type")?;
    if isinstance(interp, &func, &type_cls)? {
        return method0(interp, &this, "decorate_class", &[func]);
    }
    let iscoro = import_attr(interp, "inspect", "iscoroutinefunction")?;
    let is_coro = call(interp, &iscoro, std::slice::from_ref(&func))?;
    if truthy(interp, &is_coro)? {
        return method0(interp, &this, "decorate_async_callable", &[func]);
    }
    method0(interp, &this, "decorate_callable", &[func])
}

/// `_patch.decorate_class(self, klass)`.
pub(super) fn patch_decorate_class(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch.decorate_class", &["self", "klass"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let klass = b.req(1);
    let names = builtin(interp, "dir", std::slice::from_ref(&klass))?;
    for name_val in to_vec(interp, &names)? {
        let name = to_str(interp, &name_val)?;
        let prefix = test_prefix(interp)?;
        if !name.starts_with(&prefix) {
            continue;
        }
        let attr_value = getattr(interp, &klass, &name)?;
        if !hasattr(interp, &attr_value, "__call__")? {
            continue;
        }
        let patcher = method0(interp, &this, "copy", &[])?;
        let decorated = call(interp, &patcher, &[attr_value])?;
        setattr(interp, &klass, &name, decorated)?;
    }
    Ok(klass)
}

/// `_patch.decoration_helper(self, patched, args, keywargs)`.
pub(super) fn patch_decoration_helper(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "_patch.decoration_helper",
        &["self", "patched", "args", "keywargs"],
    );
    let b = bind(&SIG, args)?;
    let _ = interp;
    let st = state()?;
    let helper = super::support::bare_instance(&st.decoration_helper_cls);
    super::support::dict_set(&helper, "patched", b.req(1));
    super::support::dict_set(&helper, "args", b.req(2));
    super::support::dict_set(&helper, "keywargs", b.req(3));
    Ok(helper)
}

/// The decoration helper's `__enter__`: enter every patching of `patched`.
pub(super) fn decoration_helper_enter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("decoration_helper.__enter__", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let patched = dict_get(&this, "patched").unwrap_or_else(Value::none);
    let call_args = dict_get(&this, "args").unwrap_or_else(|| Value::tuple(Vec::new()));
    let keywargs = dict_get(&this, "keywargs").unwrap_or_else(new_dict);
    let exit_stack_cls = import_attr(interp, "contextlib", "ExitStack")?;
    let exit_stack = call(interp, &exit_stack_cls, &[])?;
    method0(interp, &exit_stack, "__enter__", &[])?;
    super::support::dict_set(&this, "_exit_stack", exit_stack.clone());

    let entered = (|| -> Result<Value> {
        let mut extra_args = Vec::new();
        let patchings = getattr(interp, &patched, "patchings")?;
        for patching in to_vec(interp, &patchings)? {
            let arg = method0(
                interp,
                &exit_stack,
                "enter_context",
                std::slice::from_ref(&patching),
            )?;
            let attribute_name = getattr(interp, &patching, "attribute_name")?;
            if !attribute_name.is_none() {
                method0(interp, &keywargs, "update", &[arg])?;
            } else {
                let new = getattr(interp, &patching, "new")?;
                if is_default(&new)? {
                    extra_args.push(arg);
                }
            }
        }
        let mut all = to_vec(interp, &call_args)?;
        all.extend(extra_args);
        Ok(Value::tuple(vec![Value::tuple(all), keywargs.clone()]))
    })();
    match entered {
        Ok(value) => Ok(value),
        Err(error) => {
            let info = exc_info(interp, &error)?;
            let suppressed = method0(interp, &exit_stack, "__exit__", &info)?;
            if truthy(interp, &suppressed)? {
                return Err(super::support::runtime_error("generator didn't yield"));
            }
            Err(error)
        }
    }
}

/// The decoration helper's `__exit__(typ, val, tb)`.
pub(super) fn decoration_helper_exit(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "decoration_helper.__exit__",
        &["self", "typ", "value", "traceback"],
    );
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let Some(exit_stack) = dict_get(&this, "_exit_stack") else {
        return Ok(Value::bool_(false));
    };
    let result = method0(
        interp,
        &exit_stack,
        "__exit__",
        &[b.req(1), b.req(2), b.req(3)],
    )?;
    Ok(Value::bool_(truthy(interp, &result)?))
}

/// `_patch.decorate_callable(self, func)` / `decorate_async_callable`.
pub(super) fn patch_decorate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_async: bool,
) -> Result<Value> {
    let sig = Sig::new(
        if is_async {
            "_patch.decorate_async_callable"
        } else {
            "_patch.decorate_callable"
        },
        &["self", "func"],
    );
    let b = bind(&sig, args)?;
    let this = b.req(0);
    let func = b.req(1);
    if hasattr(interp, &func, "patchings")? {
        let patchings = getattr(interp, &func, "patchings")?;
        method0(interp, &patchings, "append", &[this])?;
        return Ok(func);
    }
    let patched = make_function(
        Closure::Patched {
            patcher: this.clone(),
            func: func.clone(),
            is_async,
        },
        "patched",
        if is_async {
            "_patch.decorate_async_callable.<locals>.patched"
        } else {
            "_patch.decorate_callable.<locals>.patched"
        },
    )?;
    update_wrapper(interp, &patched, &func)?;
    if is_async {
        let mark = import_attr(interp, "inspect", "markcoroutinefunction")?;
        call(interp, &mark, std::slice::from_ref(&patched))?;
    }
    setattr(interp, &patched, "patchings", Value::list(vec![this]))?;
    Ok(patched)
}

/// `patched(*args, **keywargs)`.
pub(super) fn patched_call(
    interp: &mut Interpreter,
    function: &Value,
    patcher: &Value,
    func: &Value,
    is_async: bool,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (pos, kw) = split_args(args);
    let keywargs = dict_from(&kw)?;
    let helper = method0(
        interp,
        patcher,
        "decoration_helper",
        &[function.clone(), Value::tuple(pos), keywargs],
    )?;
    let func = func.clone();
    if !is_async {
        return with_cm(interp, &helper, move |interp, entered| {
            let (new_args, new_kw) = unpack_entered(interp, &entered)?;
            call_kw(interp, &func, &new_args, &new_kw)
        });
    }
    coroutine(move |interp| {
        let enter = getattr(interp, &helper, "__enter__")?;
        let exit = getattr(interp, &helper, "__exit__")?;
        let entered = call(interp, &enter, &[])?;
        let awaitable = (|| -> Result<Value> {
            let (new_args, new_kw) = unpack_entered(interp, &entered)?;
            call_kw(interp, &func, &new_args, &new_kw)
        })();
        let awaitable = match awaitable {
            Ok(awaitable) => awaitable,
            Err(error) => return finish_with(interp, &exit, Err(error)).map(Flow::Return),
        };
        Ok(Flow::Await(
            awaitable,
            Box::new(move |interp, result| finish_with(interp, &exit, result).map(Flow::Return)),
        ))
    })
}

/// Run `__exit__` for the outcome of a `with` body.
fn finish_with(interp: &mut Interpreter, exit: &Value, outcome: Result<Value>) -> Result<Value> {
    match outcome {
        Ok(value) => {
            call(interp, exit, &[Value::none(), Value::none(), Value::none()])?;
            Ok(value)
        }
        Err(error) => {
            let info = exc_info(interp, &error)?;
            let suppressed = call(interp, exit, &info)?;
            if truthy(interp, &suppressed)? {
                Ok(Value::none())
            } else {
                Err(error)
            }
        }
    }
}

/// `(newargs, newkeywargs)` of the decoration helper.
fn unpack_entered(interp: &mut Interpreter, entered: &Value) -> Result<CallParts> {
    let parts = to_vec(interp, entered)?;
    if parts.len() != 2 {
        return Err(value_error("too many values to unpack (expected 2)"));
    }
    let new_args = to_vec(interp, &parts[0])?;
    let new_kw = super::support::kw_pairs(interp, &parts[1])?;
    Ok((new_args, new_kw))
}

/// `_patch.get_original(self)`.
pub(super) fn patch_get_original(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch.get_original", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let (original, local) = get_original(interp, &this)?;
    Ok(Value::tuple(vec![original, Value::bool_(local)]))
}

fn get_original(interp: &mut Interpreter, this: &Value) -> Result<(Value, bool)> {
    let getter = getattr(interp, this, "getter")?;
    let target = call(interp, &getter, &[])?;
    let name_val = getattr(interp, this, "attribute")?;
    let name = to_str(interp, &name_val)?;
    let default = super::support::default()?;

    let lookup = try_except(interp, "AttributeError", |interp| {
        let dict = getattr(interp, &target, "__dict__")?;
        try_except(interp, "KeyError", |interp| {
            crate::builtin_modules::operator::getitem_value(interp, dict.clone(), name_val.clone())
        })
    })?;
    let (original, local) = match lookup {
        Ok(Ok(original)) => (original, true),
        _ => (
            getattr_opt(interp, &target, &name)?.unwrap_or_else(|| default.clone()),
            false,
        ),
    };

    let builtins_names = super::support::global("_builtins")?;
    let module_type = import_attr(interp, "types", "ModuleType")?;
    if contains(interp, &name_val, &builtins_names)? && isinstance(interp, &target, &module_type)? {
        setattr(interp, this, "create", Value::bool_(true))?;
    }

    let create = getattr(interp, this, "create")?;
    if !truthy(interp, &create)? && original.is_identical_to(&default) {
        let target_text = to_str(interp, &target)?;
        let name_text = repr(interp, &name_val)?;
        return Err(super::support::attribute_error(format!(
            "{target_text} does not have the attribute {name_text}"
        )));
    }
    Ok((original, local))
}

/// `_patch.__enter__(self)`: perform the patch.
pub(super) fn patch_enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch.__enter__", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let st = state()?;
    let mut new = getattr(interp, &this, "new")?;
    let mut spec = getattr(interp, &this, "spec")?;
    let mut spec_set = getattr(interp, &this, "spec_set")?;
    let mut autospec = getattr(interp, &this, "autospec")?;
    let kwargs = getattr(interp, &this, "kwargs")?;
    let new_callable = getattr(interp, &this, "new_callable")?;
    let getter = getattr(interp, &this, "getter")?;
    let target = call(interp, &getter, &[])?;
    setattr(interp, &this, "target", target.clone())?;

    let is_false = |v: &Value| matches!(v.kind(), crate::value::ValueKind::Bool(false));
    let is_true = |v: &Value| matches!(v.kind(), crate::value::ValueKind::Bool(true));
    // normalise False to None
    if is_false(&spec) {
        spec = Value::none();
    }
    if is_false(&spec_set) {
        spec_set = Value::none();
    }
    if is_false(&autospec) {
        autospec = Value::none();
    }

    if !spec.is_none() && !autospec.is_none() {
        return Err(type_error("Can't specify spec and autospec"));
    }
    // `spec_set not in (True, None)` compares with `==`, so `1` passes too.
    if (!spec.is_none() || !autospec.is_none())
        && !contains(
            interp,
            &spec_set,
            &Value::tuple(vec![Value::bool_(true), Value::none()]),
        )?
    {
        return Err(type_error(
            "Can't provide explicit spec_set *and* spec or autospec",
        ));
    }

    let (original, local) = get_original(interp, &this)?;
    let attribute = getattr(interp, &this, "attribute")?;
    let kw_pairs = super::support::kw_pairs(interp, &kwargs)?;

    if is_default(&new)? && autospec.is_none() {
        let mut inherit = false;
        if is_true(&spec) {
            // set spec to the object we are replacing
            spec = original.clone();
            if is_true(&spec_set) {
                spec_set = original.clone();
                spec = Value::none();
            }
        } else if !spec.is_none() {
            if is_true(&spec_set) {
                spec_set = spec.clone();
                spec = Value::none();
            }
        } else if is_true(&spec_set) {
            spec_set = original.clone();
        }

        if !spec.is_none() || !spec_set.is_none() {
            if is_default(&original)? {
                return Err(type_error("Can't use 'spec' with create=True"));
            }
            if super::support::is_type(&original) {
                // If we're patching out a class and there is a spec
                inherit = true;
            }
        }
        let mut klass = if spec.is_none() && is_async_obj(interp, &original)? {
            cls_value(&st.async_mock)
        } else {
            cls_value(&st.magic_mock)
        };
        let mut class_kwargs: Vec<(String, Value)> = Vec::new();
        if !new_callable.is_none() {
            klass = new_callable.clone();
        } else if !spec.is_none() || !spec_set.is_none() {
            let this_spec = if spec_set.is_none() {
                spec.clone()
            } else {
                spec_set.clone()
            };
            let not_callable = if is_list(&this_spec) {
                !contains(interp, &Value::string("__call__"), &this_spec)?
            } else {
                !is_callable(interp, &this_spec)?
            };
            if is_async_obj(interp, &this_spec)? {
                klass = cls_value(&st.async_mock);
            } else if not_callable {
                klass = cls_value(&st.non_callable_magic_mock);
            }
        }

        if !spec.is_none() {
            class_kwargs.push(("spec".to_string(), spec.clone()));
        }
        if !spec_set.is_none() {
            class_kwargs.push(("spec_set".to_string(), spec_set.clone()));
        }

        // add a name to mocks
        if super::support::is_type(&klass)
            && issubclass(interp, &klass, &cls_value(&st.non_callable_mock))?
            && truthy(interp, &attribute)?
        {
            class_kwargs.push(("name".to_string(), attribute.clone()));
        }

        for (k, v) in &kw_pairs {
            match class_kwargs.iter_mut().find(|(ck, _)| ck == k) {
                Some(slot) => slot.1 = v.clone(),
                None => class_kwargs.push((k.clone(), v.clone())),
            }
        }
        new = call_kw(interp, &klass, &[], &class_kwargs)?;

        if inherit && is_instance_mock(&st, &new) {
            // we can only tell if the instance should be callable if the
            // spec is not a list
            let this_spec = if spec_set.is_none() {
                spec.clone()
            } else {
                spec_set.clone()
            };
            if !is_list(&this_spec) && !instance_callable(interp, &this_spec)? {
                klass = cls_value(&st.non_callable_magic_mock);
            }
            match class_kwargs.iter().position(|(k, _)| k == "name") {
                Some(pos) => {
                    class_kwargs.remove(pos);
                }
                None => {
                    return Err(PyError::named("KeyError", "'name'".to_string()));
                }
            }
            let mut kw = vec![
                ("_new_parent".to_string(), new.clone()),
                ("_new_name".to_string(), Value::string("()")),
            ];
            kw.extend(class_kwargs);
            let ret = call_kw(interp, &klass, &[], &kw)?;
            setattr(interp, &new, "return_value", ret)?;
        }
    } else if !autospec.is_none() {
        // spec is ignored, new *must* be default, spec_set is treated
        // as a boolean. Should we check spec is not None and that spec_set
        // is a bool?
        if !is_default(&new)? {
            return Err(type_error(
                "autospec creates the mock for you. Can't specify autospec and new.",
            ));
        }
        if is_default(&original)? {
            return Err(type_error("Can't use 'autospec' with create=True"));
        }
        let spec_set_flag = Value::bool_(truthy(interp, &spec_set)?);
        if is_true(&autospec) {
            autospec = original.clone();
        }

        if is_instance_mock(&st, &target) {
            let attr_text = repr(interp, &attribute)?;
            let target_text = repr(interp, &target)?;
            let autospec_text = repr(interp, &autospec)?;
            return Err(invalid_spec(
                interp,
                format!(
                    "Cannot autospec attr {attr_text} as the patch target has already been mocked out. [target={target_text}, attr={autospec_text}]"
                ),
            )?);
        }
        if is_instance_mock(&st, &autospec) {
            let target_name =
                getattr_opt(interp, &target, "__name__")?.unwrap_or_else(|| target.clone());
            let attr_text = repr(interp, &attribute)?;
            let name_text = repr(interp, &target_name)?;
            let target_text = repr(interp, &target)?;
            let autospec_text = repr(interp, &autospec)?;
            return Err(invalid_spec(
                interp,
                format!(
                    "Cannot autospec attr {attr_text} from target {name_text} as it has already been mocked out. [target={target_text}, attr={autospec_text}]"
                ),
            )?);
        }

        let create_autospec = super::support::global("create_autospec")?;
        let mut kw = vec![
            ("spec_set".to_string(), spec_set_flag),
            ("_name".to_string(), attribute.clone()),
        ];
        kw.extend(kw_pairs);
        new = call_kw(interp, &create_autospec, &[autospec], &kw)?;
    } else if truthy(interp, &kwargs)? {
        // can't set keyword args when we aren't creating the mock
        // XXXX If new is a Mock we could call new.configure_mock(**kwargs)
        return Err(type_error("Can't pass kwargs to a mock we aren't creating"));
    }

    let new_attr = new.clone();
    setattr(interp, &this, "temp_original", original)?;
    setattr(interp, &this, "is_local", Value::bool_(local))?;
    let exit_stack_cls = import_attr(interp, "contextlib", "ExitStack")?;
    let exit_stack = call(interp, &exit_stack_cls, &[])?;
    setattr(interp, &this, "_exit_stack", exit_stack)?;

    let outcome = (|| -> Result<Value> {
        let attribute_name = to_str(interp, &attribute)?;
        setattr(interp, &target, &attribute_name, new_attr)?;
        let patch_attribute_name = getattr(interp, &this, "attribute_name")?;
        if !patch_attribute_name.is_none() {
            let extra_args = new_dict();
            let self_new = getattr(interp, &this, "new")?;
            if is_default(&self_new)? {
                method0(
                    interp,
                    &extra_args,
                    "__setitem__",
                    &[patch_attribute_name.clone(), new.clone()],
                )?;
            }
            let additional = getattr(interp, &this, "additional_patchers")?;
            for patching in to_vec(interp, &additional)? {
                let stack = getattr(interp, &this, "_exit_stack")?;
                let arg = method0(
                    interp,
                    &stack,
                    "enter_context",
                    std::slice::from_ref(&patching),
                )?;
                let patching_new = getattr(interp, &patching, "new")?;
                if is_default(&patching_new)? {
                    method0(interp, &extra_args, "update", &[arg])?;
                }
            }
            return Ok(extra_args);
        }
        Ok(new.clone())
    })();
    match outcome {
        Ok(value) => Ok(value),
        Err(error) => {
            let info = exc_info(interp, &error)?;
            let exited = method0(interp, &this, "__exit__", &info)?;
            if !truthy(interp, &exited)? {
                return Err(error);
            }
            Ok(Value::none())
        }
    }
}

/// `_patch.__exit__(self, *exc_info)`: undo the patch.
pub(super) fn patch_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, exc_info, kw) = super::support::self_and_rest("_patch.__exit__", args)?;
    if let Some((k, _)) = kw.first() {
        return Err(type_error(format!(
            "_patch.__exit__() got an unexpected keyword argument '{k}'"
        )));
    }
    let is_local = getattr(interp, &this, "is_local")?;
    let temp_original = getattr(interp, &this, "temp_original")?;
    let target = getattr(interp, &this, "target")?;
    let attribute = getattr(interp, &this, "attribute")?;
    let attribute = to_str(interp, &attribute)?;
    if truthy(interp, &is_local)? && !is_default(&temp_original)? {
        setattr(interp, &target, &attribute, temp_original)?;
    } else {
        delattr(interp, &target, &attribute)?;
        let create = getattr(interp, &this, "create")?;
        if !truthy(interp, &create)?
            && (!hasattr(interp, &target, &attribute)?
                || matches!(
                    attribute.as_str(),
                    "__doc__"
                        | "__module__"
                        | "__defaults__"
                        | "__annotations__"
                        | "__kwdefaults__"
                ))
        {
            // needed for proxy objects like django settings
            setattr(interp, &target, &attribute, temp_original)?;
        }
    }

    delattr(interp, &this, "temp_original")?;
    delattr(interp, &this, "is_local")?;
    delattr(interp, &this, "target")?;
    let exit_stack = getattr(interp, &this, "_exit_stack")?;
    delattr(interp, &this, "_exit_stack")?;
    method0(interp, &exit_stack, "__exit__", &exc_info)
}

/// `_patch.start(self)` / `_patch_dict.start(self)`.
pub(super) fn patcher_start(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let sig = Sig::new(qualname, &["self"]);
    let this = bind(&sig, args)?.req(0);
    let result = method0(interp, &this, "__enter__", &[])?;
    let list = if qualname.starts_with("_patch_dict") {
        active_patches(interp)?
    } else {
        getattr(interp, &this, "_active_patches")?
    };
    method0(interp, &list, "append", &[this])?;
    Ok(result)
}

/// `_patch.stop(self)` / `_patch_dict.stop(self)`.
pub(super) fn patcher_stop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let sig = Sig::new(qualname, &["self"]);
    let this = bind(&sig, args)?.req(0);
    let list = if qualname.starts_with("_patch_dict") {
        active_patches(interp)?
    } else {
        getattr(interp, &this, "_active_patches")?
    };
    let removed = try_except(interp, "ValueError", |interp| {
        method0(interp, &list, "remove", std::slice::from_ref(&this))
    })?;
    if removed.is_err() {
        // If the patch hasn't been started this will fail
        return Ok(Value::none());
    }
    method0(
        interp,
        &this,
        "__exit__",
        &[Value::none(), Value::none(), Value::none()],
    )
}

// ---------------------------------------------------------------------------
// patch / patch.object / patch.multiple / patch.stopall
// ---------------------------------------------------------------------------

/// `_patch_object.<locals>.<lambda>` / `partial(pkgutil.resolve_name, target)`.
fn object_getter(target: Value) -> Result<Value> {
    make_function(
        Closure::Getter { target },
        "<lambda>",
        "_patch_object.<locals>.<lambda>",
    )
}

fn resolve_getter(interp: &mut Interpreter, target: &Value) -> Result<Value> {
    let partial = import_attr(interp, "functools", "partial")?;
    let resolve = import_attr(interp, "pkgutil", "resolve_name")?;
    call(interp, &partial, &[resolve, target.clone()])
}

/// `_get_target(target)`.
pub(super) fn get_target(interp: &mut Interpreter, target: &Value) -> Result<(Value, Value)> {
    let split = str_of(target).and_then(|text| {
        text.rsplit_once('.')
            .map(|(t, a)| (t.to_string(), a.to_string()))
    });
    let Some((module, attribute)) = split else {
        let text = repr(interp, target)?;
        return Err(type_error(format!(
            "Need a valid target to patch. You supplied: {text}"
        )));
    };
    let getter = resolve_getter(interp, &Value::string(&module))?;
    Ok((getter, Value::string(&attribute)))
}

pub(super) fn get_target_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_get_target", &["target"]);
    let target = bind(&SIG, args)?.req(0);
    let (getter, attribute) = get_target(interp, &target)?;
    Ok(Value::tuple(vec![getter, attribute]))
}

const PATCH_SIG: Sig = Sig::new(
    "patch",
    &[
        "target",
        "new",
        "spec",
        "create",
        "spec_set",
        "autospec",
        "new_callable",
    ],
)
.defaults(6)
.kwonly(&["unsafe"])
.varkw();

/// `patch(target, new=DEFAULT, spec=None, create=False, spec_set=None, autospec=None, new_callable=None, *, unsafe=False, **kwargs)`.
pub(super) fn patch_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let b = bind(&PATCH_SIG, args)?;
    let default = super::support::default()?;
    let (getter, attribute) = get_target(interp, &b.req(0))?;
    let kwargs = dict_from(&b.kwargs)?;
    new_patcher(
        interp,
        getter,
        attribute,
        b.or(1, || default.clone()),
        b.or_none(2),
        b.or(3, || Value::bool_(false)),
        b.or_none(4),
        b.or_none(5),
        b.or_none(6),
        kwargs,
        Some(b.or(7, || Value::bool_(false))),
    )
}

const PATCH_OBJECT_SIG: Sig = Sig::new(
    "_patch_object",
    &[
        "target",
        "attribute",
        "new",
        "spec",
        "create",
        "spec_set",
        "autospec",
        "new_callable",
    ],
)
.defaults(6)
.kwonly(&["unsafe"])
.varkw();

/// `patch.object(target, attribute, new=DEFAULT, ...)`.
pub(super) fn patch_object(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let b = bind(&PATCH_OBJECT_SIG, args)?;
    let target = b.req(0);
    if target.as_str().is_some() {
        let text = repr(interp, &target)?;
        return Err(type_error(format!(
            "{text} must be the actual object to be patched, not a str"
        )));
    }
    let default = super::support::default()?;
    let getter = object_getter(target)?;
    let kwargs = dict_from(&b.kwargs)?;
    new_patcher(
        interp,
        getter,
        b.req(1),
        b.or(2, || default.clone()),
        b.or_none(3),
        b.or(4, || Value::bool_(false)),
        b.or_none(5),
        b.or_none(6),
        b.or_none(7),
        kwargs,
        Some(b.or(8, || Value::bool_(false))),
    )
}

const PATCH_MULTIPLE_SIG: Sig = Sig::new(
    "_patch_multiple",
    &[
        "target",
        "spec",
        "create",
        "spec_set",
        "autospec",
        "new_callable",
    ],
)
.defaults(5)
.varkw();

/// `patch.multiple(target, spec=None, create=False, spec_set=None, autospec=None, new_callable=None, **kwargs)`.
pub(super) fn patch_multiple(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let b = bind(&PATCH_MULTIPLE_SIG, args)?;
    let target = b.req(0);
    let getter = if target.as_str().is_some() {
        resolve_getter(interp, &target)?
    } else {
        object_getter(target)?
    };
    if b.kwargs.is_empty() {
        return Err(value_error(
            "Must supply at least one keyword argument with patch.multiple",
        ));
    }
    let spec = b.or_none(1);
    let create = b.or(2, || Value::bool_(false));
    let spec_set = b.or_none(3);
    let autospec = b.or_none(4);
    let new_callable = b.or_none(5);
    let mut patchers = Vec::new();
    for (attribute, new) in &b.kwargs {
        let patcher = new_patcher(
            interp,
            getter.clone(),
            Value::string(attribute),
            new.clone(),
            spec.clone(),
            create.clone(),
            spec_set.clone(),
            autospec.clone(),
            new_callable.clone(),
            new_dict(),
            None,
        )?;
        setattr(interp, &patcher, "attribute_name", Value::string(attribute))?;
        patchers.push(patcher);
    }
    let first = patchers.remove(0);
    let additional = getattr(interp, &first, "additional_patchers")?;
    for p in patchers {
        method0(interp, &additional, "append", &[p])?;
    }
    Ok(first)
}

/// `patch.stopall()`: stop all active patches, LIFO to unroll nested patches.
pub(super) fn patch_stopall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch_stopall", &[]);
    bind(&SIG, args)?;
    let list = active_patches(interp)?;
    // `for patch in reversed(_patch._active_patches): patch.stop()`
    let mut index = super::support::len_of(interp, &list)? - 1;
    while index >= 0 {
        let len = super::support::len_of(interp, &list)?;
        if index >= len {
            break;
        }
        let item = method0(interp, &list, "__getitem__", &[Value::int(index)])?;
        index -= 1;
        method0(interp, &item, "stop", &[])?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _patch_dict
// ---------------------------------------------------------------------------

/// `_patch_dict.__init__(self, in_dict, values=(), clear=False, **kwargs)`.
pub(super) fn patch_dict_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "_patch_dict.__init__",
        &["self", "in_dict", "values", "clear"],
    )
    .defaults(2)
    .varkw();
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    setattr(interp, &this, "in_dict", b.req(1))?;
    // support any argument supported by dict(...) constructor
    let values = builtin(interp, "dict", &[b.or(2, || Value::tuple(Vec::new()))])?;
    setattr(interp, &this, "values", values.clone())?;
    let extra = dict_from(&b.kwargs)?;
    method0(interp, &values, "update", &[extra])?;
    setattr(interp, &this, "clear", b.or(3, || Value::bool_(false)))?;
    setattr(interp, &this, "_original", Value::none())?;
    Ok(Value::none())
}

/// `_patch_dict.decorate_callable(self, f)` / `decorate_async_callable`.
pub(super) fn patch_dict_decorate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_async: bool,
) -> Result<Value> {
    let sig = Sig::new(
        if is_async {
            "_patch_dict.decorate_async_callable"
        } else {
            "_patch_dict.decorate_callable"
        },
        &["self", "f"],
    );
    let b = bind(&sig, args)?;
    let this = b.req(0);
    let func = b.req(1);
    let inner = make_function(
        Closure::PatchDictInner {
            patcher: this,
            func: func.clone(),
            is_async,
        },
        "_inner",
        if is_async {
            "_patch_dict.decorate_async_callable.<locals>._inner"
        } else {
            "_patch_dict.decorate_callable.<locals>._inner"
        },
    )?;
    update_wrapper(interp, &inner, &func)?;
    if is_async {
        let mark = import_attr(interp, "inspect", "markcoroutinefunction")?;
        call(interp, &mark, std::slice::from_ref(&inner))?;
    }
    Ok(inner)
}

/// `_patch_dict.decorate_callable.<locals>._inner(*args, **kw)`.
pub(super) fn patch_dict_inner_call(
    interp: &mut Interpreter,
    patcher: &Value,
    func: &Value,
    is_async: bool,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (pos, kw) = split_args(args);
    if !is_async {
        method0(interp, patcher, "_patch_dict", &[])?;
        let outcome = call_kw(interp, func, &pos, &kw);
        let unpatched = method0(interp, patcher, "_unpatch_dict", &[]);
        let value = outcome?;
        unpatched?;
        return Ok(value);
    }
    let patcher = patcher.clone();
    let func = func.clone();
    coroutine(move |interp| {
        method0(interp, &patcher, "_patch_dict", &[])?;
        let awaitable = match call_kw(interp, &func, &pos, &kw) {
            Ok(awaitable) => awaitable,
            Err(error) => {
                method0(interp, &patcher, "_unpatch_dict", &[])?;
                return Err(error);
            }
        };
        Ok(Flow::Await(
            awaitable,
            Box::new(move |interp, result| {
                method0(interp, &patcher, "_unpatch_dict", &[])?;
                result.map(Flow::Return)
            }),
        ))
    })
}

/// `_patch_dict.decorate_class(self, klass)`.
pub(super) fn patch_dict_decorate_class(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch_dict.decorate_class", &["self", "klass"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let klass = b.req(1);
    let st = state()?;
    let names = builtin(interp, "dir", std::slice::from_ref(&klass))?;
    for name_val in to_vec(interp, &names)? {
        let name = to_str(interp, &name_val)?;
        let attr_value = getattr(interp, &klass, &name)?;
        let prefix = test_prefix(interp)?;
        if name.starts_with(&prefix) && hasattr(interp, &attr_value, "__call__")? {
            let in_dict = getattr(interp, &this, "in_dict")?;
            let values = getattr(interp, &this, "values")?;
            let clear = getattr(interp, &this, "clear")?;
            let decorator = call(
                interp,
                &cls_value(&st.patch_dict_cls),
                &[in_dict, values, clear],
            )?;
            let decorated = call(interp, &decorator, &[attr_value])?;
            setattr(interp, &klass, &name, decorated)?;
        }
    }
    Ok(klass)
}

/// `_patch_dict.__enter__(self)`.
pub(super) fn patch_dict_enter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch_dict.__enter__", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    method0(interp, &this, "_patch_dict", &[])?;
    getattr(interp, &this, "in_dict")
}

/// `_patch_dict._patch_dict(self)`.
pub(super) fn patch_dict_patch(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch_dict._patch_dict", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let values = getattr(interp, &this, "values")?;
    let mut in_dict = getattr(interp, &this, "in_dict")?;
    if str_of(&in_dict).is_some() {
        let resolve = import_attr(interp, "pkgutil", "resolve_name")?;
        let resolved = call(interp, &resolve, &[in_dict])?;
        setattr(interp, &this, "in_dict", resolved)?;
        in_dict = getattr(interp, &this, "in_dict")?;
    }
    let clear = getattr(interp, &this, "clear")?;

    let original = match try_except(interp, "AttributeError", |interp| {
        call_method(interp, &in_dict, "copy", &[], &[])
    })? {
        Ok(original) => original,
        Err(_) => {
            // dict like object with no copy method
            // must support iteration over keys
            let original = new_dict();
            for key in to_vec(interp, &in_dict)? {
                let value = method0(interp, &in_dict, "__getitem__", std::slice::from_ref(&key))?;
                method0(interp, &original, "__setitem__", &[key, value])?;
            }
            original
        }
    };
    setattr(interp, &this, "_original", original)?;

    if truthy(interp, &clear)? {
        clear_dict(interp, &in_dict)?;
    }

    let updated = try_except(interp, "AttributeError", |interp| {
        method0(interp, &in_dict, "update", std::slice::from_ref(&values))
    })?;
    if updated.is_err() {
        // dict like object with no update method
        for key in to_vec(interp, &values)? {
            let value = method0(interp, &values, "__getitem__", std::slice::from_ref(&key))?;
            method0(interp, &in_dict, "__setitem__", &[key, value])?;
        }
    }
    Ok(Value::none())
}

/// `_patch_dict._unpatch_dict(self)`.
pub(super) fn patch_dict_unpatch(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_patch_dict._unpatch_dict", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let in_dict = getattr(interp, &this, "in_dict")?;
    let original = getattr(interp, &this, "_original")?;
    clear_dict(interp, &in_dict)?;
    let updated = try_except(interp, "AttributeError", |interp| {
        method0(interp, &in_dict, "update", std::slice::from_ref(&original))
    })?;
    if updated.is_err() {
        for key in to_vec(interp, &original)? {
            let value = method0(interp, &original, "__getitem__", std::slice::from_ref(&key))?;
            method0(interp, &in_dict, "__setitem__", &[key, value])?;
        }
    }
    Ok(Value::none())
}

/// `_patch_dict.__exit__(self, *args)`.
pub(super) fn patch_dict_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _, _) = super::support::self_and_rest("_patch_dict.__exit__", args)?;
    let original = getattr(interp, &this, "_original")?;
    if !original.is_none() {
        method0(interp, &this, "_unpatch_dict", &[])?;
    }
    Ok(Value::bool_(false))
}

/// `_clear_dict(in_dict)`.
pub(super) fn clear_dict(interp: &mut Interpreter, in_dict: &Value) -> Result<()> {
    let cleared = try_except(interp, "AttributeError", |interp| {
        method0(interp, in_dict, "clear", &[])
    })?;
    if cleared.is_err() {
        let keys = to_vec(interp, in_dict)?;
        for key in keys {
            method0(interp, in_dict, "__delitem__", &[key])?;
        }
    }
    Ok(())
}

pub(super) fn clear_dict_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_clear_dict", &["in_dict"]);
    let in_dict = bind(&SIG, args)?.req(0);
    clear_dict(interp, &in_dict)?;
    Ok(Value::none())
}

/// The `patch` function object, carrying `object` / `dict` / `multiple` /
/// `stopall` / `TEST_PREFIX`.
pub(super) fn make_patch(
    interp: &mut Interpreter,
    object: Value,
    dict: Value,
    multiple: Value,
    stopall: Value,
) -> Result<Value> {
    let patch = make_function(Closure::Patch, "patch", "patch")?;
    let doc = super::docs::callable_doc("unittest.mock.patch")
        .flatten()
        .map(Value::string)
        .unwrap_or_else(Value::none);
    super::functions::set_meta(&patch, "__doc__", doc)?;
    setattr(interp, &patch, "object", object)?;
    setattr(interp, &patch, "dict", dict)?;
    setattr(interp, &patch, "multiple", multiple)?;
    setattr(interp, &patch, "stopall", stopall)?;
    setattr(interp, &patch, "TEST_PREFIX", Value::string("test"))?;
    let _ = attr;
    Ok(patch)
}
