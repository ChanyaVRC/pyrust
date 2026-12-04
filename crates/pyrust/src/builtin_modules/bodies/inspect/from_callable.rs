//! `_signature_from_callable` and its helpers:
//! `_signature_get_user_defined_method`, `_signature_get_partial`,
//! `_signature_bound_method`, `_signature_is_builtin`,
//! `_signature_is_functionlike`, `_signature_strip_non_python_syntax`,
//! `_signature_fromstr`, `_signature_from_builtin`,
//! `_signature_from_function` and `_descriptor_get`.
//!
//! PyRust adaptations (each one keeps CPython's result):
//! - Builtin callable types (`function`, `classmethod`, the descriptor
//!   types, ...) have no `__get__` on the type and `types.MethodType` cannot
//!   bind an arbitrary receiver, so `_descriptor_get` of a Python function
//!   (or of a native function carrying `__signature__`, like the generated
//!   `dataclasses` methods) yields an internal bound pair that is then
//!   handled as the source handles a `types.MethodType`; other descriptors
//!   are bound through their own `__get__`.
//! - A native function carrying `__signature__` (generated `dataclasses`
//!   methods) counts as user-defined, and when bound to an instance its
//!   signature drops the bound argument like a method's.
//! - `range` and `bytearray` resolve `__new__` and `__init__` to `object`'s,
//!   so a `builtins` type is only given `object`'s signature when CPython's
//!   type does not define its own constructor either.

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::callargs::{
    KEYWORD_ONLY, POSITIONAL_ONLY, POSITIONAL_OR_KEYWORD, VAR_KEYWORD, VAR_POSITIONAL,
    get_annotations, kind_index,
};
use super::members::{getattr_static_str, unwrap_with};
use super::predicates::{
    isbuiltin, isclass, iscode, isfunction, ismethod, ismethoddescriptor, ismodule,
};
use super::support::{
    builtin, call, call_builtin, call_kw, call_method, call_method_kw, callable, collect, contains,
    empty, getattr_opt, getattr_or, getitem, global, global_attr, hasattr, is, isinstance,
    isinstance_builtin, new_dict, raise_from, raise_from_none, repr_of, sentinel, setitem, slice,
    text_of, truthy, try_except, type_error, type_is_types, type_of, types_attr, value_error, void,
};

/// The keyword arguments of `_signature_from_callable`.
pub(super) struct Options {
    pub(super) follow_wrapper_chains: bool,
    pub(super) skip_bound_arg: bool,
    pub(super) globals: Value,
    pub(super) locals: Value,
    pub(super) eval_str: bool,
    pub(super) sigcls: Value,
}

/// A callable as `_signature_from_callable` sees it.
pub(super) enum Callable {
    Object(Value),
    /// `types.MethodType(func, receiver)`.
    Bound {
        func: Value,
        receiver: Value,
    },
}

// ---------------------------------------------------------------------------
// Callable classification
// ---------------------------------------------------------------------------

/// `type(obj) in _NonUserDefinedCallables or type(obj) is
/// types.MethodDescriptorType`.
fn is_non_user_defined_callable(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    for name in [
        "WrapperDescriptorType",
        "MethodWrapperType",
        "ClassMethodDescriptorType",
        "BuiltinFunctionType",
        "MethodDescriptorType",
    ] {
        if type_is_types(interp, obj, name)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A native callable that carries its own `__signature__` (the methods the
/// native `dataclasses` module generates) stands in for a Python function.
fn has_native_signature(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    Ok(is_non_user_defined_callable(interp, obj)? && hasattr(interp, obj, "__signature__")?)
}

/// `_signature_is_builtin(obj)`.
pub(super) fn signature_is_builtin(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    if isbuiltin(interp, obj)?
        || ismethoddescriptor(interp, obj)?
        || is_non_user_defined_callable(interp, obj)?
    {
        return Ok(true);
    }
    // Can't test 'isinstance(type)' here, as it would
    // also be True for regular python classes
    let type_class = builtin(interp, "type")?;
    let object_class = builtin(interp, "object")?;
    Ok(is(obj, &type_class) || is(obj, &object_class))
}

/// `_signature_is_functionlike(obj)`.
pub(super) fn signature_is_functionlike(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    if !callable(interp, obj)? || isclass(interp, obj)? {
        // All function-like objects are obviously callables,
        // and not classes.
        return Ok(false);
    }
    let void = void()?;
    let name = getattr_or(interp, obj, "__name__", Value::none())?;
    let code = getattr_or(interp, obj, "__code__", Value::none())?;
    let defaults = getattr_or(interp, obj, "__defaults__", void.clone())?;
    let kwdefaults = getattr_or(interp, obj, "__kwdefaults__", void)?;
    let annotations = getattr_or(interp, obj, "__annotations__", Value::none())?;

    Ok(iscode(interp, &code)?
        && isinstance_builtin(interp, &name, "str")?
        && (defaults.is_none() || isinstance_builtin(interp, &defaults, "tuple")?)
        && (kwdefaults.is_none() || isinstance_builtin(interp, &kwdefaults, "dict")?)
        && (isinstance_builtin(interp, &annotations, "dict")? || annotations.is_none()))
}

// ---------------------------------------------------------------------------
// Descriptors
// ---------------------------------------------------------------------------

/// `_descriptor_get(descriptor, obj)`.
pub(super) fn descriptor_get(
    interp: &mut Interpreter,
    descriptor: &Value,
    obj: &Value,
) -> Result<Callable> {
    if isclass(interp, descriptor)? {
        return Ok(Callable::Object(descriptor.clone()));
    }
    if isfunction(interp, descriptor)? || has_native_signature(interp, descriptor)? {
        return Ok(Callable::Bound {
            func: descriptor.clone(),
            receiver: obj.clone(),
        });
    }
    let missing = sentinel()?;
    let get = getattr_or(interp, &type_of(descriptor), "__get__", missing.clone())?;
    if !is(&get, &missing) {
        let value = call(
            interp,
            get,
            &[descriptor.clone(), obj.clone(), type_of(obj)],
        )?;
        return Ok(Callable::Object(value));
    }
    let bound_get = getattr_or(interp, descriptor, "__get__", missing.clone())?;
    if !is(&bound_get, &missing) {
        let value = call(interp, bound_get, &[obj.clone(), type_of(obj)])?;
        return Ok(Callable::Object(value));
    }
    Ok(Callable::Object(descriptor.clone()))
}

/// A [`Callable`] as a Python value (`_descriptor_get` called from Python).
pub(super) fn callable_value(interp: &mut Interpreter, target: Callable) -> Result<Value> {
    match target {
        Callable::Object(value) => Ok(value),
        Callable::Bound { func, receiver } => {
            if let ValueKind::UserFunction(function) = func.kind() {
                match receiver.kind() {
                    ValueKind::PyInstance(instance) => {
                        return Ok(Value::bound_method(
                            std::rc::Rc::clone(function),
                            std::rc::Rc::clone(instance),
                        ));
                    }
                    ValueKind::PyClass(class) => {
                        return Ok(Value::class_bound_method(
                            std::rc::Rc::clone(function),
                            std::rc::Rc::clone(class),
                        ));
                    }
                    _ => {}
                }
            }
            let method_type = types_attr(interp, "MethodType")?;
            call(interp, method_type, &[func, receiver])
        }
    }
}

/// `_signature_get_user_defined_method(cls, method_name)`.
pub(super) fn get_user_defined_method(
    interp: &mut Interpreter,
    cls: &Value,
    method_name: &str,
) -> Result<Option<Callable>> {
    let meth = if method_name == "__new__" {
        getattr_or(interp, cls, method_name, Value::none())?
    } else {
        getattr_static_str(interp, cls, method_name, Value::none())?
    };
    if meth.is_none()
        || (is_non_user_defined_callable(interp, &meth)?
            && !has_native_signature(interp, &meth)?
            && crate::builtin_modules::collections::generated_new(&meth).is_none())
    {
        // Once '__signature__' will be added to 'C'-level
        // callables, this check won't be necessary
        return Ok(None);
    }
    if method_name != "__new__" {
        return descriptor_get(interp, &meth, cls).map(Some);
    }
    Ok(Some(Callable::Object(meth)))
}

// ---------------------------------------------------------------------------
// Signature transformations
// ---------------------------------------------------------------------------

/// `tuple(sig.parameters.values())`.
fn parameter_values(interp: &mut Interpreter, sig: &Value) -> Result<Vec<Value>> {
    let parameters = interp.get_attr(sig, "parameters")?;
    let values = call_method(interp, &parameters, "values", &[])?;
    collect(interp, &values)
}

/// `sig.replace(parameters=params)`.
fn replace_parameters(interp: &mut Interpreter, sig: &Value, params: Value) -> Result<Value> {
    call_method_kw(interp, sig, "replace", &[], &[("parameters", params)])
}

/// `_signature_bound_method(sig)`.
pub(super) fn signature_bound_method(interp: &mut Interpreter, sig: &Value) -> Result<Value> {
    let params = parameter_values(interp, sig)?;
    let first_kind = match params.first() {
        Some(first) => {
            let kind = interp.get_attr(first, "kind")?;
            kind_index(interp, &kind)?
        }
        None => return Err(value_error("invalid method signature")),
    };
    if matches!(first_kind, Some(VAR_KEYWORD | KEYWORD_ONLY)) {
        return Err(value_error("invalid method signature"));
    }
    let params = if matches!(first_kind, Some(POSITIONAL_OR_KEYWORD | POSITIONAL_ONLY)) {
        // Drop first parameter:
        // '(p1, p2[, ...])' -> '(p2[, ...])'
        params[1..].to_vec()
    } else {
        if first_kind != Some(VAR_POSITIONAL) {
            // Unless we add a new parameter type we never
            // get here
            return Err(value_error("invalid argument type"));
        }
        // It's a var-positional parameter.
        // Do nothing. '(*args[, ...])' -> '(*args[, ...])'
        params
    };
    replace_parameters(interp, sig, Value::tuple(params))
}

/// `_signature_get_partial(wrapped_sig, partial, extra_args=())`.
pub(super) fn signature_get_partial(
    interp: &mut Interpreter,
    wrapped_sig: &Value,
    partial: &Value,
    extra_args: Vec<Value>,
) -> Result<Value> {
    let old_params = interp.get_attr(wrapped_sig, "parameters")?;
    let ordered_dict = global("OrderedDict")?;
    let old_items = call_method(interp, &old_params, "items", &[])?;
    let new_params = call(interp, ordered_dict, &[old_items])?;

    let args = interp.get_attr(partial, "args")?;
    let mut partial_args = if truthy(interp, &args)? {
        collect(interp, &args)?
    } else {
        Vec::new()
    };
    let keywords = interp.get_attr(partial, "keywords")?;
    let partial_keywords = if truthy(interp, &keywords)? {
        keywords
    } else {
        new_dict()
    };

    if !extra_args.is_empty() {
        let mut combined = extra_args;
        combined.extend(partial_args);
        partial_args = combined;
    }

    let bound = try_except(interp, "TypeError", |interp| {
        let mut kw = Vec::new();
        let items = call_method(interp, &partial_keywords, "items", &[])?;
        for item in collect(interp, &items)? {
            let pair = collect(interp, &item)?;
            let Some(name) = text_of(&pair[0]) else {
                return Err(type_error("keywords must be strings"));
            };
            kw.push((name, pair[1].clone()));
        }
        let kw: Vec<(&str, Value)> = kw.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        call_method_kw(interp, wrapped_sig, "bind_partial", &partial_args, &kw)
    })?;
    let ba = match bound {
        Ok(ba) => ba,
        Err(ex) => {
            let shown = repr_of(interp, partial)?;
            let msg = format!("partial object {shown} has incorrect arguments");
            return Err(raise_from(interp, value_error(msg), ex));
        }
    };

    let arguments = interp.get_attr(&ba, "arguments")?;
    let mut transform_to_kwonly = false;
    let items = call_method(interp, &old_params, "items", &[])?;
    for item in collect(interp, &items)? {
        let pair = collect(interp, &item)?;
        let (param_name, param) = (pair[0].clone(), pair[1].clone());
        let kind_value = interp.get_attr(&param, "kind")?;
        let kind = super::support::generation()?
            .kinds
            .iter()
            .position(|k| is(k, &kind_value));
        let found = try_except(interp, "KeyError", |interp| {
            getitem(interp, &arguments, param_name.clone())
        })?;
        if let Ok(arg_value) = found {
            if kind == Some(POSITIONAL_ONLY) {
                // If positional-only parameter is bound by partial,
                // it effectively disappears from the signature
                call_method(
                    interp,
                    &new_params,
                    "pop",
                    std::slice::from_ref(&param_name),
                )?;
                continue;
            }

            if kind == Some(POSITIONAL_OR_KEYWORD) {
                if contains(interp, &partial_keywords, &param_name)? {
                    // This means that this parameter, and all parameters
                    // after it should be keyword-only (and var-positional
                    // should be removed).
                    transform_to_kwonly = true;
                    // Set the new default value
                    let replaced = call_method_kw(
                        interp,
                        &param,
                        "replace",
                        &[],
                        &[("default", arg_value.clone())],
                    )?;
                    setitem(interp, &new_params, param_name.clone(), replaced)?;
                } else {
                    // was passed as a positional argument
                    let name = interp.get_attr(&param, "name")?;
                    call_method(interp, &new_params, "pop", &[name])?;
                    continue;
                }
            }

            if kind == Some(KEYWORD_ONLY) {
                // Set the new default value
                let replaced =
                    call_method_kw(interp, &param, "replace", &[], &[("default", arg_value)])?;
                setitem(interp, &new_params, param_name.clone(), replaced)?;
            }
        }

        if transform_to_kwonly {
            if kind == Some(POSITIONAL_ONLY) {
                return Err(PyError::named("AssertionError", String::new()));
            }
            if kind == Some(POSITIONAL_OR_KEYWORD) {
                let current = getitem(interp, &new_params, param_name.clone())?;
                let kwonly = super::support::generation()?.kinds[KEYWORD_ONLY].clone();
                let new_param =
                    call_method_kw(interp, &current, "replace", &[], &[("kind", kwonly)])?;
                setitem(interp, &new_params, param_name.clone(), new_param)?;
                call_method(interp, &new_params, "move_to_end", &[param_name])?;
            } else if matches!(kind, Some(KEYWORD_ONLY | VAR_KEYWORD)) {
                call_method(interp, &new_params, "move_to_end", &[param_name])?;
            } else if kind == Some(VAR_POSITIONAL) {
                let name = interp.get_attr(&param, "name")?;
                call_method(interp, &new_params, "pop", &[name])?;
            }
        }
    }

    let values = call_method(interp, &new_params, "values", &[])?;
    replace_parameters(interp, wrapped_sig, values)
}

// ---------------------------------------------------------------------------
// Text signatures
// ---------------------------------------------------------------------------

/// `_signature_strip_non_python_syntax(signature)` for `str` text: the
/// token strings of the signature concatenated (`", "` after each comma),
/// without the `$` marking the "self" parameter, and that parameter's
/// index.
pub(super) fn strip_non_python_syntax_text(signature: &str) -> (String, Option<i64>) {
    let mut self_parameter = None;
    let mut current_parameter = 0i64;
    let mut text = String::new();
    let lines: Vec<&str> = signature.split('\n').filter(|l| !l.is_empty()).collect();
    let source = lines.join("\n");
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == ' ' || c == '\t' || c == '\n' || c == '\x0c' || c == '\r' {
            i += 1;
            continue;
        }
        if c == '#' {
            // A comment token keeps its text up to the end of the line.
            let start = i;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            text.extend(&chars[start..i]);
            continue;
        }
        if c == '\'' || c == '"' {
            let start = i;
            let triple = i + 2 < chars.len() && chars[i + 1] == c && chars[i + 2] == c;
            i += if triple { 3 } else { 1 };
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if triple {
                    if i + 2 < chars.len()
                        && chars[i] == c
                        && chars[i + 1] == c
                        && chars[i + 2] == c
                    {
                        i += 3;
                        break;
                    }
                } else if chars[i] == c {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let end = i.min(chars.len());
            text.extend(&chars[start..end]);
            continue;
        }
        if c == ',' {
            current_parameter += 1;
            text.push_str(", ");
            i += 1;
            continue;
        }
        if c == '$' {
            if self_parameter.is_none() {
                self_parameter = Some(current_parameter);
            }
            i += 1;
            continue;
        }
        text.push(c);
        i += 1;
    }
    let clean = text.trim_matches(|c: char| pyrust_builtins::string::is_python_space_cp(c as u32));
    (clean.replace('\n', ""), self_parameter)
}

/// `_signature_strip_non_python_syntax(signature)`.
pub(super) fn strip_non_python_syntax(
    interp: &mut Interpreter,
    signature: &Value,
) -> Result<(Value, Option<i64>)> {
    if !truthy(interp, signature)? {
        return Ok((signature.clone(), None));
    }
    let Some(text) = text_of(signature) else {
        // `signature.split('\n')` of a non-`str` raises on its own.
        call_method(interp, signature, "split", &[Value::string("\n")])?;
        return Err(type_error("signature must be a str"));
    };
    if !text.is_ascii() {
        // `l.encode('ascii')` of the source.
        for line in text.split('\n').filter(|l| !l.is_empty()) {
            call_method(
                interp,
                &Value::string(line),
                "encode",
                &[Value::string("ascii")],
            )?;
        }
    }
    let (clean, self_parameter) = strip_non_python_syntax_text(&text);
    Ok((Value::string(clean), self_parameter))
}

/// `ast.<name>`.
fn ast_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    global_attr(interp, "ast", name)
}

/// `wrap_value(s)` of `_signature_fromstr`: the value of the dotted name
/// `s`, looked up in the object's module and then in `sys.modules`, as an
/// `ast.Constant`.
fn wrap_value(
    interp: &mut Interpreter,
    s: &str,
    module_dict: &Value,
    sys_module_dict: &Value,
) -> Result<Value> {
    let source = Value::string(s);
    let value = match try_except(interp, "NameError", |interp| {
        call_builtin(interp, "eval", &[source.clone(), module_dict.clone()])
    })? {
        Ok(value) => value,
        Err(_) => match try_except(interp, "NameError", |interp| {
            call_builtin(interp, "eval", &[source.clone(), sys_module_dict.clone()])
        })? {
            Ok(value) => value,
            Err(_) => return Err(value_error(String::new())),
        },
    };
    let literal = value.is_none()
        || ["str", "int", "float", "bytes", "bool"]
            .iter()
            .map(|name| isinstance_builtin(interp, &value, name))
            .collect::<Result<Vec<bool>>>()?
            .into_iter()
            .any(|b| b);
    if literal {
        let constant = ast_attr(interp, "Constant")?;
        return call(interp, constant, &[value]);
    }
    Err(value_error(String::new()))
}

/// `RewriteSymbolics().visit(node)` of `_signature_fromstr`.
fn rewrite_symbolics(
    interp: &mut Interpreter,
    node: &Value,
    module_dict: &Value,
    sys_module_dict: &Value,
) -> Result<Value> {
    let kind = super::support::type_name(node);
    match kind.as_str() {
        "Attribute" => {
            let mut parts = Vec::new();
            let mut n = node.clone();
            while super::support::type_name(&n) == "Attribute" {
                let attr = interp.get_attr(&n, "attr")?;
                parts.push(super::support::str_of(interp, &attr)?);
                n = interp.get_attr(&n, "value")?;
            }
            if super::support::type_name(&n) != "Name" {
                return Err(value_error(String::new()));
            }
            let id = interp.get_attr(&n, "id")?;
            parts.push(super::support::str_of(interp, &id)?);
            parts.reverse();
            wrap_value(interp, &parts.join("."), module_dict, sys_module_dict)
        }
        "Name" => {
            let ctx = interp.get_attr(node, "ctx")?;
            let load = ast_attr(interp, "Load")?;
            if !isinstance(interp, &ctx, &load)? {
                return Err(value_error(String::new()));
            }
            let id = interp.get_attr(node, "id")?;
            let id = super::support::str_of(interp, &id)?;
            wrap_value(interp, &id, module_dict, sys_module_dict)
        }
        "BinOp" => {
            // Support constant folding of a couple simple binary operations
            // commonly used to define default values in text signatures
            let left = interp.get_attr(node, "left")?;
            let left = rewrite_symbolics(interp, &left, module_dict, sys_module_dict)?;
            let right = interp.get_attr(node, "right")?;
            let right = rewrite_symbolics(interp, &right, module_dict, sys_module_dict)?;
            if super::support::type_name(&left) != "Constant"
                || super::support::type_name(&right) != "Constant"
            {
                return Err(value_error(String::new()));
            }
            let op = interp.get_attr(node, "op")?;
            let op = match super::support::type_name(&op).as_str() {
                "Add" => crate::ast::BinaryOp::Add,
                "Sub" => crate::ast::BinaryOp::Sub,
                "BitOr" => crate::ast::BinaryOp::BitOr,
                _ => return Err(value_error(String::new())),
            };
            let left = interp.get_attr(&left, "value")?;
            let right = interp.get_attr(&right, "value")?;
            let value = interp.eval_binary(left, op, right)?;
            let constant = ast_attr(interp, "Constant")?;
            call(interp, constant, &[value])
        }
        _ => {
            // NodeTransformer.generic_visit
            let ast_class = ast_attr(interp, "AST")?;
            let fields = getattr_or(interp, node, "_fields", Value::tuple(Vec::new()))?;
            for field in collect(interp, &fields)? {
                let Some(name) = text_of(&field) else {
                    continue;
                };
                let Some(old_value) = getattr_opt(interp, node, &name)? else {
                    continue;
                };
                if isinstance_builtin(interp, &old_value, "list")? {
                    let mut new_values = Vec::new();
                    for value in collect(interp, &old_value)? {
                        if isinstance(interp, &value, &ast_class)? {
                            let value =
                                rewrite_symbolics(interp, &value, module_dict, sys_module_dict)?;
                            if value.is_none() {
                                continue;
                            }
                            new_values.push(value);
                        } else {
                            new_values.push(value);
                        }
                    }
                    call_method(
                        interp,
                        &old_value,
                        "__setitem__",
                        &[
                            crate::interpreter::make_slice_value(None, None, None),
                            Value::list(new_values),
                        ],
                    )?;
                } else if isinstance(interp, &old_value, &ast_class)? {
                    let new_node =
                        rewrite_symbolics(interp, &old_value, module_dict, sys_module_dict)?;
                    if new_node.is_none() {
                        call_builtin(interp, "delattr", &[node.clone(), field.clone()])?;
                    } else {
                        interp.assign_attr(node.clone(), &name, new_node)?;
                    }
                }
            }
            Ok(node.clone())
        }
    }
}

/// `_signature_fromstr(cls, obj, s, skip_bound_arg=True)`.
pub(super) fn signature_fromstr(
    interp: &mut Interpreter,
    cls: &Value,
    obj: &Value,
    s: &Value,
    skip_bound_arg: bool,
) -> Result<Value> {
    let parameter_cls = interp.get_attr(cls, "_parameter_cls")?;

    let (clean_signature, self_parameter) = strip_non_python_syntax(interp, s)?;
    let clean = super::support::str_of(interp, &clean_signature)?;
    let program = format!("def foo{clean}: pass");

    let parse = ast_attr(interp, "parse")?;
    let module = match try_except(interp, "SyntaxError", |interp| {
        call(interp, parse, &[Value::string(program)])
    })? {
        Ok(module) => module,
        Err(_) => Value::none(),
    };

    let module_class = ast_attr(interp, "Module")?;
    if !isinstance(interp, &module, &module_class)? {
        let shown = repr_of(interp, obj)?;
        return Err(value_error(format!(
            "{shown} builtin has invalid signature"
        )));
    }

    let body = interp.get_attr(&module, "body")?;
    let f = getitem(interp, &body, Value::int(0))?;
    let f_args = interp.get_attr(&f, "args")?;

    let mut parameters: Vec<Value> = Vec::new();
    let empty = interp.get_attr(&parameter_cls, "empty")?;

    let mut module_dict = new_dict();
    let module_name = getattr_or(interp, obj, "__module__", Value::none())?;
    if truthy(interp, &module_name)? {
        let modules = global_attr(interp, "sys", "modules")?;
        let found = call_method(interp, &modules, "get", &[module_name, Value::none()])?;
        if truthy(interp, &found)? {
            module_dict = interp.get_attr(&found, "__dict__")?;
        }
    }
    let sys_module_dict = {
        let modules = global_attr(interp, "sys", "modules")?;
        call_method(interp, &modules, "copy", &[])?
    };

    let invalid = |interp: &mut Interpreter| -> PyError {
        match repr_of(interp, obj) {
            Ok(shown) => value_error(format!("{shown} builtin has invalid signature")),
            Err(err) => err,
        }
    };

    let p = |interp: &mut Interpreter,
             parameters: &mut Vec<Value>,
             name_node: &Value,
             default_node: &Value,
             kind: &Value|
     -> Result<()> {
        let annotation = interp.get_attr(name_node, "annotation")?;
        if !annotation.is_none() {
            return Err(value_error("Annotations are not currently supported"));
        }
        let name = interp.get_attr(name_node, "arg")?;
        let mut default = empty.clone();
        if !default_node.is_none() && truthy(interp, default_node)? && !is(default_node, &empty) {
            let evaluated = try_except(interp, "ValueError", |interp| {
                let node = rewrite_symbolics(interp, default_node, &module_dict, &sys_module_dict)?;
                let literal_eval = ast_attr(interp, "literal_eval")?;
                call(interp, literal_eval, &[node])
            })?;
            match evaluated {
                Ok(value) => default = value,
                Err(err) => {
                    let error = invalid(interp);
                    return Err(raise_from_none(interp, error, Some(err)));
                }
            }
        }
        let param = call_kw(
            interp,
            parameter_cls.clone(),
            &[name, kind.clone()],
            &[("default", default), ("annotation", empty.clone())],
        )?;
        parameters.push(param);
        Ok(())
    };

    // non-keyword-only parameters
    let posonlyargs = interp.get_attr(&f_args, "posonlyargs")?;
    let posonlyargs = collect(interp, &posonlyargs)?;
    let args = interp.get_attr(&f_args, "args")?;
    let args = collect(interp, &args)?;
    let defaults = interp.get_attr(&f_args, "defaults")?;
    let defaults = collect(interp, &defaults)?;
    let total_non_kw_args = posonlyargs.len() + args.len();
    let required_non_kw_args = total_non_kw_args as i64 - defaults.len() as i64;
    let default_for = |index: usize| -> Value {
        let offset = index as i64 - required_non_kw_args;
        if offset < 0 {
            Value::none()
        } else {
            defaults
                .get(offset as usize)
                .cloned()
                .unwrap_or_else(Value::none)
        }
    };

    let kind = interp.get_attr(&parameter_cls, "POSITIONAL_ONLY")?;
    for (index, name) in posonlyargs.iter().enumerate() {
        p(interp, &mut parameters, name, &default_for(index), &kind)?;
    }

    let kind = interp.get_attr(&parameter_cls, "POSITIONAL_OR_KEYWORD")?;
    for (index, name) in args.iter().enumerate() {
        p(
            interp,
            &mut parameters,
            name,
            &default_for(posonlyargs.len() + index),
            &kind,
        )?;
    }

    // *args
    let vararg = interp.get_attr(&f_args, "vararg")?;
    if truthy(interp, &vararg)? {
        let kind = interp.get_attr(&parameter_cls, "VAR_POSITIONAL")?;
        p(interp, &mut parameters, &vararg, &empty, &kind)?;
    }

    // keyword-only arguments
    let kind = interp.get_attr(&parameter_cls, "KEYWORD_ONLY")?;
    let kwonlyargs = interp.get_attr(&f_args, "kwonlyargs")?;
    let kw_defaults = interp.get_attr(&f_args, "kw_defaults")?;
    let kw_defaults = collect(interp, &kw_defaults)?;
    for (name, default) in collect(interp, &kwonlyargs)?.iter().zip(kw_defaults.iter()) {
        p(interp, &mut parameters, name, default, &kind)?;
    }

    // **kwargs
    let kwarg = interp.get_attr(&f_args, "kwarg")?;
    if truthy(interp, &kwarg)? {
        let kind = interp.get_attr(&parameter_cls, "VAR_KEYWORD")?;
        p(interp, &mut parameters, &kwarg, &empty, &kind)?;
    }

    if self_parameter.is_some() {
        // Possibly strip the bound argument:
        //    - We *always* strip first bound argument if
        //      it is a module.
        //    - We don't strip first bound argument if
        //      skip_bound_arg is False.
        if parameters.is_empty() {
            return Err(PyError::named("AssertionError", String::new()));
        }
        let this = getattr_or(interp, obj, "__self__", Value::none())?;
        let self_isbound = !this.is_none();
        let self_ismodule = ismodule(interp, &this)?;
        if self_isbound && (self_ismodule || skip_bound_arg) {
            parameters.remove(0);
        } else {
            // for builtins, self parameter is always positional-only!
            let kind = interp.get_attr(&parameter_cls, "POSITIONAL_ONLY")?;
            let first = call_method_kw(interp, &parameters[0], "replace", &[], &[("kind", kind)])?;
            parameters[0] = first;
        }
    }

    let cls_empty = interp.get_attr(cls, "empty")?;
    call_kw(
        interp,
        cls.clone(),
        &[Value::list(parameters)],
        &[("return_annotation", cls_empty)],
    )
}

/// `_signature_from_builtin(cls, func, skip_bound_arg=True)`.
pub(super) fn signature_from_builtin(
    interp: &mut Interpreter,
    cls: &Value,
    func: &Value,
    skip_bound_arg: bool,
) -> Result<Value> {
    if !signature_is_builtin(interp, func)? {
        let shown = repr_of(interp, func)?;
        return Err(type_error(format!(
            "{shown} is not a Python builtin function"
        )));
    }
    let s = getattr_or(interp, func, "__text_signature__", Value::none())?;
    if !truthy(interp, &s)? {
        let shown = repr_of(interp, func)?;
        return Err(value_error(format!(
            "no signature found for builtin {shown}"
        )));
    }
    signature_fromstr(interp, cls, func, &s, skip_bound_arg)
}

/// `_signature_from_function(cls, func, skip_bound_arg=True, globals=None,
/// locals=None, eval_str=False)`.
pub(super) fn signature_from_function(
    interp: &mut Interpreter,
    cls: &Value,
    func: &Value,
    skip_bound_arg: bool,
    globals: &Value,
    locals: &Value,
    eval_str: bool,
) -> Result<Value> {
    let mut is_duck_function = false;
    if !isfunction(interp, func)? {
        if signature_is_functionlike(interp, func)? {
            is_duck_function = true;
        } else {
            // If it's not a pure Python function, and not a duck type
            // of pure function:
            let shown = repr_of(interp, func)?;
            return Err(type_error(format!("{shown} is not a Python function")));
        }
    }

    let s = getattr_or(interp, func, "__text_signature__", Value::none())?;
    if truthy(interp, &s)? {
        return signature_fromstr(interp, cls, func, &s, skip_bound_arg);
    }

    let parameter = interp.get_attr(cls, "_parameter_cls")?;
    let empty = empty()?;
    let kinds = super::support::generation()?.kinds.clone();

    // Parameter information.
    let func_code = interp.get_attr(func, "__code__")?;
    let pos_count = interp.get_attr(&func_code, "co_argcount")?;
    let pos_count = super::support::int_of(interp, &pos_count)?;
    let arg_names = interp.get_attr(&func_code, "co_varnames")?;
    let posonly_count = interp.get_attr(&func_code, "co_posonlyargcount")?;
    let posonly_count = super::support::int_of(interp, &posonly_count)?;
    let positional = slice(interp, &arg_names, Value::none(), Value::int(pos_count))?;
    let positional = collect(interp, &positional)?;
    let keyword_only_count = interp.get_attr(&func_code, "co_kwonlyargcount")?;
    let keyword_only_count = super::support::int_of(interp, &keyword_only_count)?;
    let keyword_only = slice(
        interp,
        &arg_names,
        Value::int(pos_count),
        Value::int(pos_count + keyword_only_count),
    )?;
    let keyword_only = collect(interp, &keyword_only)?;
    let annotations = get_annotations(interp, func, globals, locals, &Value::bool_(eval_str))?;
    let defaults = interp.get_attr(func, "__defaults__")?;
    let kwdefaults = interp.get_attr(func, "__kwdefaults__")?;

    let defaults_list = if truthy(interp, &defaults)? {
        collect(interp, &defaults)?
    } else {
        Vec::new()
    };
    let pos_default_count = defaults_list.len() as i64;

    let annotation_of = |interp: &mut Interpreter, name: &Value| -> Result<Value> {
        call_method(interp, &annotations, "get", &[name.clone(), empty.clone()])
    };
    let make = |interp: &mut Interpreter,
                name: Value,
                kind: usize,
                default: Option<Value>,
                annotation: Value|
     -> Result<Value> {
        let mut kw = vec![("annotation", annotation), ("kind", kinds[kind].clone())];
        if let Some(default) = default {
            kw.push(("default", default));
        }
        call_kw(interp, parameter.clone(), &[name], &kw)
    };

    let mut parameters = Vec::new();

    let non_default_count = (pos_count - pos_default_count).max(0) as usize;
    let mut posonly_left = posonly_count;

    // Non-keyword-only parameters w/o defaults.
    for name in positional.iter().take(non_default_count) {
        let kind = if posonly_left > 0 {
            POSITIONAL_ONLY
        } else {
            POSITIONAL_OR_KEYWORD
        };
        let annotation = annotation_of(interp, name)?;
        parameters.push(make(interp, name.clone(), kind, None, annotation)?);
        if posonly_left > 0 {
            posonly_left -= 1;
        }
    }

    // ... w/ defaults.
    for (offset, name) in positional.iter().skip(non_default_count).enumerate() {
        let kind = if posonly_left > 0 {
            POSITIONAL_ONLY
        } else {
            POSITIONAL_OR_KEYWORD
        };
        let annotation = annotation_of(interp, name)?;
        let default = match defaults_list.get(offset) {
            Some(default) => default.clone(),
            None => getitem(interp, &defaults, Value::int(offset as i64))?,
        };
        parameters.push(make(interp, name.clone(), kind, Some(default), annotation)?);
        if posonly_left > 0 {
            posonly_left -= 1;
        }
    }

    let flags = interp.get_attr(&func_code, "co_flags")?;
    let flags = super::support::int_of(interp, &flags)?;

    // *args
    if flags & super::predicates::CO_VARARGS != 0 {
        let name = getitem(
            interp,
            &arg_names,
            Value::int(pos_count + keyword_only_count),
        )?;
        let annotation = annotation_of(interp, &name)?;
        parameters.push(make(interp, name, VAR_POSITIONAL, None, annotation)?);
    }

    // Keyword-only parameters.
    for name in keyword_only {
        let mut default = empty.clone();
        if !kwdefaults.is_none() {
            default = call_method(interp, &kwdefaults, "get", &[name.clone(), empty.clone()])?;
        }
        let annotation = annotation_of(interp, &name)?;
        parameters.push(make(interp, name, KEYWORD_ONLY, Some(default), annotation)?);
    }
    // **kwargs
    if flags & super::predicates::CO_VARKEYWORDS != 0 {
        let mut index = pos_count + keyword_only_count;
        if flags & super::predicates::CO_VARARGS != 0 {
            index += 1;
        }
        let name = getitem(interp, &arg_names, Value::int(index))?;
        let annotation = annotation_of(interp, &name)?;
        parameters.push(make(interp, name, VAR_KEYWORD, None, annotation)?);
    }

    // Is 'func' is a pure Python function - don't validate the
    // parameters list (for correct order and defaults), it should be OK.
    let return_annotation = call_method(
        interp,
        &annotations,
        "get",
        &[Value::string("return"), empty],
    )?;
    call_kw(
        interp,
        cls.clone(),
        &[Value::list(parameters)],
        &[
            ("return_annotation", return_annotation),
            ("__validate_parameters__", Value::bool_(is_duck_function)),
        ],
    )
}

/// The signature text of the two native factories CPython defines in Python
/// (`collections.namedtuple`, `typing.NamedTuple`), whose native stand-ins
/// have no code object to derive it from.
fn namedtuple_factory_signature(
    interp: &mut Interpreter,
    obj: &Value,
) -> Result<Option<&'static str>> {
    let module = getattr_or(interp, obj, "__module__", Value::none())?;
    let name = getattr_or(interp, obj, "__name__", Value::none())?;
    let (Some(module), Some(name)) = (text_of(&module), text_of(&name)) else {
        return Ok(None);
    };
    Ok(match (module.as_str(), name.as_str()) {
        ("collections", "namedtuple") if !isclass(interp, obj)? => {
            Some("(typename, field_names, *, rename=False, defaults=None, module=None)")
        }
        ("typing", "NamedTuple") if isclass(interp, obj)? => {
            Some("(typename, fields=None, /, **kwargs)")
        }
        _ => None,
    })
}

/// The signature CPython derives from the `eval`'d `__new__(_cls, x, y=...)`
/// lambda of a `namedtuple()` class: `_cls` and the fields as
/// positional-or-keyword parameters with the function's `__defaults__` (which
/// align to the last parameters) and `__annotations__`.
fn signature_from_generated_new(
    interp: &mut Interpreter,
    cls: &Value,
    parts: crate::builtin_modules::collections::GeneratedNew,
) -> Result<Value> {
    let parameter = interp.get_attr(cls, "_parameter_cls")?;
    let empty = empty()?;
    let kind = super::support::generation()?.kinds[POSITIONAL_OR_KEYWORD].clone();
    let first_default = parts.params.len().saturating_sub(parts.defaults.len());
    let mut parameters = Vec::with_capacity(parts.params.len());
    for (index, name) in parts.params.iter().enumerate() {
        let name = Value::string(name.as_str());
        let annotation = call_method(
            interp,
            &parts.annotations,
            "get",
            &[name.clone(), empty.clone()],
        )?;
        let mut keywords = vec![("annotation", annotation), ("kind", kind.clone())];
        if index >= first_default {
            keywords.push(("default", parts.defaults[index - first_default].clone()));
        }
        parameters.push(call_kw(interp, parameter.clone(), &[name], &keywords)?);
    }
    call_kw(
        interp,
        cls.clone(),
        &[Value::list(parameters)],
        &[
            ("return_annotation", empty),
            ("__validate_parameters__", Value::bool_(false)),
        ],
    )
}

/// Whether `obj` is a `builtins` type that defines its own `__new__` or
/// `__init__` in CPython.  A few of them (`range`, `bytearray`) resolve both
/// to `object`'s here, which must not make their signature `object`'s.
fn builtin_type_defines_constructor(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let Some(name) = getattr_opt(interp, obj, "__name__")?.and_then(|name| text_of(&name)) else {
        return Ok(false);
    };
    let builtins = interp.load_module("builtins")?;
    if !getattr_opt(interp, &builtins, &name)?.is_some_and(|value| is(&value, obj)) {
        return Ok(false);
    }
    Ok(["__new__", "__init__"].into_iter().any(|method| {
        pyrust_builtins::text_signature::defining_type(&name, method)
            .is_some_and(|owner| owner != "object")
    }))
}

// ---------------------------------------------------------------------------
// _signature_from_callable
// ---------------------------------------------------------------------------

/// `_signature_from_callable(obj, *, follow_wrapper_chains=True,
/// skip_bound_arg=True, globals=None, locals=None, eval_str=False, sigcls)`.
pub(super) fn signature_from_callable(
    interp: &mut Interpreter,
    obj: &Value,
    opts: &Options,
) -> Result<Value> {
    signature_of(interp, Callable::Object(obj.clone()), opts)
}

fn signature_of(interp: &mut Interpreter, target: Callable, opts: &Options) -> Result<Value> {
    let obj = match target {
        Callable::Bound { func, .. } => {
            // In this case we skip the first parameter of the underlying
            // function (usually `self` or `cls`).
            let sig = signature_of(interp, Callable::Object(func), opts)?;
            return if opts.skip_bound_arg {
                signature_bound_method(interp, &sig)
            } else {
                Ok(sig)
            };
        }
        Callable::Object(obj) => obj,
    };

    if !callable(interp, &obj)? {
        let shown = repr_of(interp, &obj)?;
        return Err(type_error(format!("{shown} is not a callable object")));
    }

    if ismethod(interp, &obj)? {
        // In this case we skip the first parameter of the underlying
        // function (usually `self` or `cls`).
        let func = interp.get_attr(&obj, "__func__")?;
        let sig = signature_of(interp, Callable::Object(func), opts)?;
        return if opts.skip_bound_arg {
            signature_bound_method(interp, &sig)
        } else {
            Ok(sig)
        };
    }

    // The `__new__` a `namedtuple()` call generated stands in for CPython's
    // Python function.
    if let Some(parts) = crate::builtin_modules::collections::generated_new(&obj) {
        return signature_from_generated_new(interp, &opts.sigcls, parts);
    }

    if let Some(text) = namedtuple_factory_signature(interp, &obj)? {
        return signature_fromstr(
            interp,
            &opts.sigcls,
            &obj,
            &Value::string(text),
            opts.skip_bound_arg,
        );
    }

    if has_native_signature(interp, &obj)? {
        // A native method bound to an instance forwards `__signature__` to
        // its function, like a `types.MethodType`.
        let this = getattr_or(interp, &obj, "__self__", Value::none())?;
        if !this.is_none() && !ismodule(interp, &this)? {
            let mut sig = interp.get_attr(&obj, "__signature__")?;
            let signature_class = global("Signature")?;
            if !isinstance(interp, &sig, &signature_class)? && callable(interp, &sig)? {
                sig = call(interp, sig, &[])?;
            }
            return if opts.skip_bound_arg {
                signature_bound_method(interp, &sig)
            } else {
                Ok(sig)
            };
        }
    }

    let mut obj = obj;
    // Was this function wrapped by a decorator?
    if opts.follow_wrapper_chains {
        // Unwrap until we find an explicit signature or a MethodType (which will be
        // handled explicitly below).
        obj = unwrap_with(interp, &obj, &mut |interp, f| {
            Ok(hasattr(interp, f, "__signature__")? || ismethod(interp, f)?)
        })?;
        if ismethod(interp, &obj)? {
            // If the unwrapped object is a *method*, we might want to
            // skip its first parameter (self).
            // See test_signature_wrapped_bound_method for details.
            return signature_of(interp, Callable::Object(obj), opts);
        }
    }

    if let Some(sig) = getattr_opt(interp, &obj, "__signature__")?
        && !sig.is_none()
    {
        // since __text_signature__ is not writable on classes, __signature__
        // may contain text (or be a callable that returns text);
        // if so, convert it
        let o_sig = sig.clone();
        let signature_class = global("Signature")?;
        let mut sig = sig;
        if !isinstance(interp, &sig, &signature_class)?
            && !isinstance_builtin(interp, &sig, "str")?
            && callable(interp, &sig)?
        {
            sig = call(interp, sig, &[])?;
        }
        if isinstance_builtin(interp, &sig, "str")? {
            sig = signature_fromstr(interp, &opts.sigcls, &obj, &sig, true)?;
        }
        if !isinstance(interp, &sig, &signature_class)? {
            let shown = repr_of(interp, &o_sig)?;
            return Err(type_error(format!(
                "unexpected object {shown} in __signature__ attribute"
            )));
        }
        return Ok(sig);
    }

    if let Some(partialmethod) = getattr_opt(interp, &obj, "_partialmethod")? {
        let partialmethod_class = global_attr(interp, "functools", "partialmethod")?;
        if isinstance(interp, &partialmethod, &partialmethod_class)? {
            // Unbound partialmethod (see functools.partialmethod)
            // This means, that we need to calculate the signature
            // as if it's a regular partial object, but taking into
            // account that the first positional argument
            // (usually `self`, or `cls`) will not be passed
            // automatically (as for boundmethods)

            let func = interp.get_attr(&partialmethod, "func")?;
            let wrapped_sig = signature_of(interp, Callable::Object(func), opts)?;

            let sig =
                signature_get_partial(interp, &wrapped_sig, &partialmethod, vec![Value::none()])?;
            let wrapped_params = parameter_values(interp, &wrapped_sig)?;
            let Some(first_wrapped_param) = wrapped_params.first().cloned() else {
                return Err(PyError::named(
                    "IndexError",
                    "tuple index out of range".to_string(),
                ));
            };
            let first_kind = interp.get_attr(&first_wrapped_param, "kind")?;
            let parameter = global("Parameter")?;
            let var_positional = interp.get_attr(&parameter, "VAR_POSITIONAL")?;
            if is(&first_kind, &var_positional) {
                // First argument of the wrapped callable is `*args`, as in
                // `partialmethod(lambda *args)`.
                return Ok(sig);
            }
            let sig_params = parameter_values(interp, &sig)?;
            if sig_params
                .first()
                .is_some_and(|p| is(p, &first_wrapped_param))
            {
                return Err(PyError::named("AssertionError", String::new()));
            }
            let mut new_params = vec![first_wrapped_param];
            new_params.extend(sig_params);
            return replace_parameters(interp, &sig, Value::tuple(new_params));
        }
    }

    if isfunction(interp, &obj)? || signature_is_functionlike(interp, &obj)? {
        // If it's a pure Python function, or an object that is duck type
        // of a Python function (Cython functions, for instance), then:
        return signature_from_function(
            interp,
            &opts.sigcls,
            &obj,
            opts.skip_bound_arg,
            &opts.globals,
            &opts.locals,
            opts.eval_str,
        );
    }

    if signature_is_builtin(interp, &obj)? {
        return signature_from_builtin(interp, &opts.sigcls, &obj, opts.skip_bound_arg);
    }

    let partial_class = global_attr(interp, "functools", "partial")?;
    if isinstance(interp, &obj, &partial_class)? {
        let func = interp.get_attr(&obj, "func")?;
        let wrapped_sig = signature_of(interp, Callable::Object(func), opts)?;
        return signature_get_partial(interp, &wrapped_sig, &obj, Vec::new());
    }

    if isinstance_builtin(interp, &obj, "type")? {
        // obj is a class or a metaclass

        // First, let's see if it has an overloaded __call__ defined
        // in its metaclass
        if let Some(call_method) = get_user_defined_method(interp, &type_of(&obj), "__call__")? {
            return signature_of(interp, call_method, opts);
        }

        let new = get_user_defined_method(interp, &obj, "__new__")?;
        let init = get_user_defined_method(interp, &obj, "__init__")?;

        // Go through the MRO and see if any class has user-defined
        // pure Python __new__ or __init__ method
        let mro = interp.get_attr(&obj, "__mro__")?;
        let mro = collect(interp, &mro)?;
        let mut new = new;
        let mut init = init;
        for base in &mro {
            let base_dict = interp.get_attr(base, "__dict__")?;
            // Now we check if the 'obj' class has an own '__new__' method
            if new.is_some() && contains(interp, &base_dict, &Value::string("__new__"))? {
                let Some(new) = new.take() else {
                    unreachable!("checked above")
                };
                let mut sig = signature_of(interp, new, opts)?;
                if opts.skip_bound_arg {
                    sig = signature_bound_method(interp, &sig)?;
                }
                return Ok(sig);
            }
            // or an own '__init__' method
            if init.is_some() && contains(interp, &base_dict, &Value::string("__init__"))? {
                let Some(init) = init.take() else {
                    unreachable!("checked above")
                };
                return signature_of(interp, init, opts);
            }
        }

        // At this point we know, that `obj` is a class, with no user-
        // defined '__init__', '__new__', or class-level '__call__'

        for base in mro.iter().take(mro.len().saturating_sub(1)) {
            // Since '__text_signature__' is implemented as a
            // descriptor that extracts text signature from the
            // class docstring, if 'obj' is derived from a builtin
            // class, its own '__text_signature__' may be 'None'.
            // Therefore, we go through the MRO (except the last
            // class in there, which is 'object') to find the first
            // class with non-empty text signature.
            if let Some(text_sig) = getattr_opt(interp, base, "__text_signature__")?
                && truthy(interp, &text_sig)?
            {
                // If 'base' class has a __text_signature__ attribute:
                // return a signature based on it
                return signature_fromstr(interp, &opts.sigcls, base, &text_sig, true);
            }
        }

        // No '__text_signature__' was found for the 'obj' class.
        // Last option is to check if its '__init__' is
        // object.__init__ or type.__init__.
        let type_class = builtin(interp, "type")?;
        if !mro.iter().any(|base| is(base, &type_class)) {
            // We have a class (not metaclass), but no user-defined
            // __init__ or __new__ for it
            let object_class = builtin(interp, "object")?;
            let obj_init = interp.get_attr(&obj, "__init__")?;
            let object_init = interp.get_attr(&object_class, "__init__")?;
            let obj_new = interp.get_attr(&obj, "__new__")?;
            let object_new = interp.get_attr(&object_class, "__new__")?;
            if is(&obj_init, &object_init)
                && is(&obj_new, &object_new)
                && !builtin_type_defines_constructor(interp, &obj)?
            {
                // Return a signature of 'object' builtin.
                return call_method(interp, &opts.sigcls, "from_callable", &[object_class]);
            }
            let shown = repr_of(interp, &obj)?;
            return Err(value_error(format!(
                "no signature found for builtin type {shown}"
            )));
        }
    } else {
        // An object with __call__
        let call_attr = getattr_static_str(interp, &type_of(&obj), "__call__", Value::none())?;
        if !call_attr.is_none() {
            let target = descriptor_get(interp, &call_attr, &obj)?;
            return signature_of(interp, target, opts);
        }
    }

    let shown = repr_of(interp, &obj)?;
    Err(value_error(format!(
        "callable {shown} is not supported by signature"
    )))
}
