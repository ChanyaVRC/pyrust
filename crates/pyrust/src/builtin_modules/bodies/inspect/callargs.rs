//! Argument-list and annotation helpers: `get_annotations`, `getargs`,
//! `getfullargspec`, `getargvalues`, `formatannotation`,
//! `formatannotationrelativeto`, `formatargvalues`, `_missing_arguments`,
//! `_too_many`, `getcallargs` and `getclosurevars`.

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::predicates::{CO_VARARGS, CO_VARKEYWORDS, iscode, isfunction, ismethod, ismodule};
use super::support::{
    call, call_builtin, call_kw, call_method, callable, collect, contains, getattr_opt, getattr_or,
    getitem, global, global_attr, hasattr, is, isinstance, isinstance_builtin, isinstance_types,
    new_dict, raise_from, repr_of, setitem, slice, str_of, truthy, try_except, type_error,
    value_error,
};

// ---------------------------------------------------------------------------
// get_annotations
// ---------------------------------------------------------------------------

/// `get_annotations(obj, *, globals=None, locals=None, eval_str=False)`.
pub(super) fn get_annotations(
    interp: &mut Interpreter,
    obj: &Value,
    globals: &Value,
    locals: &Value,
    eval_str: &Value,
) -> Result<Value> {
    let ann;
    let mut obj_globals;
    let obj_locals;
    let unwrap;
    if isinstance_builtin(interp, obj, "type")? {
        // class
        let obj_dict = getattr_or(interp, obj, "__dict__", Value::none())?;
        ann = if truthy(interp, &obj_dict)? && hasattr(interp, &obj_dict, "get")? {
            let found = call_method(
                interp,
                &obj_dict,
                "get",
                &[Value::string("__annotations__"), Value::none()],
            )?;
            if isinstance_types(interp, &found, "GetSetDescriptorType")? {
                Value::none()
            } else {
                found
            }
        } else {
            Value::none()
        };
        obj_globals = Value::none();
        let module_name = getattr_or(interp, obj, "__module__", Value::none())?;
        if truthy(interp, &module_name)? {
            let modules = global_attr(interp, "sys", "modules")?;
            let module = call_method(interp, &modules, "get", &[module_name, Value::none()])?;
            if truthy(interp, &module)? {
                obj_globals = getattr_or(interp, &module, "__dict__", Value::none())?;
            }
        }
        let namespace = call_builtin(interp, "vars", std::slice::from_ref(obj))?;
        obj_locals = call_builtin(interp, "dict", &[namespace])?;
        unwrap = Some(obj.clone());
    } else if isinstance_types(interp, obj, "ModuleType")? {
        // module
        ann = getattr_or(interp, obj, "__annotations__", Value::none())?;
        obj_globals = interp.get_attr(obj, "__dict__")?;
        obj_locals = Value::none();
        unwrap = None;
    } else if callable(interp, obj)? {
        // this includes types.Function, types.BuiltinFunctionType,
        // types.BuiltinMethodType, functools.partial, functools.singledispatch,
        // "class funclike" from Lib/test/test_inspect... on and on it goes.
        ann = getattr_or(interp, obj, "__annotations__", Value::none())?;
        obj_globals = getattr_or(interp, obj, "__globals__", Value::none())?;
        obj_locals = Value::none();
        unwrap = Some(obj.clone());
    } else {
        let shown = repr_of(interp, obj)?;
        return Err(type_error(format!(
            "{shown} is not a module, class, or callable."
        )));
    }

    if ann.is_none() {
        return Ok(new_dict());
    }
    if !isinstance_builtin(interp, &ann, "dict")? {
        let shown = repr_of(interp, obj)?;
        return Err(value_error(format!(
            "{shown}.__annotations__ is neither a dict nor None"
        )));
    }
    if !truthy(interp, &ann)? {
        return Ok(new_dict());
    }
    if !truthy(interp, eval_str)? {
        return call_builtin(interp, "dict", &[ann]);
    }

    if let Some(mut target) = unwrap {
        let partial = global_attr(interp, "functools", "partial")?;
        loop {
            if let Some(wrapped) = getattr_opt(interp, &target, "__wrapped__")? {
                target = wrapped;
                continue;
            }
            if isinstance(interp, &target, &partial)? {
                target = interp.get_attr(&target, "func")?;
                continue;
            }
            break;
        }
        if let Some(found) = getattr_opt(interp, &target, "__globals__")? {
            obj_globals = found;
        }
    }

    let mut globals = if globals.is_none() {
        obj_globals
    } else {
        globals.clone()
    };
    let locals = if locals.is_none() {
        obj_locals
    } else {
        locals.clone()
    };
    if globals.is_none() {
        // `eval(value, None, ...)` evaluates in the calling frame, which is
        // `get_annotations`'s own frame in the `inspect` namespace.
        globals = inspect_globals(interp)?;
    }

    let result = new_dict();
    let items = call_method(interp, &ann, "items", &[])?;
    for item in collect(interp, &items)? {
        let pair = collect(interp, &item)?;
        let [key, value] = <[Value; 2]>::try_from(pair)
            .map_err(|_| PyError::runtime("inspect: bad annotations item".into()))?;
        let value = if isinstance_builtin(interp, &value, "str")? {
            call_builtin(interp, "eval", &[value, globals.clone(), locals.clone()])?
        } else {
            value
        };
        setitem(interp, &result, key, value)?;
    }
    Ok(result)
}

/// The `inspect` module's `__dict__`.
fn inspect_globals(interp: &mut Interpreter) -> Result<Value> {
    let generation = super::support::generation()?;
    let module = Value::py_module(std::rc::Rc::clone(&generation.module));
    interp.get_attr(&module, "__dict__")
}

// ---------------------------------------------------------------------------
// getargs / getfullargspec / getargvalues
// ---------------------------------------------------------------------------

/// `getargs(co)` as `(args, varargs, varkw)`.
pub(super) fn getargs_parts(interp: &mut Interpreter, co: &Value) -> Result<(Value, Value, Value)> {
    if !iscode(interp, co)? {
        let shown = repr_of(interp, co)?;
        return Err(type_error(format!("{shown} is not a code object")));
    }
    let names = interp.get_attr(co, "co_varnames")?;
    let argcount = interp.get_attr(co, "co_argcount")?;
    let mut nargs = super::support::int_of(interp, &argcount)?;
    let kwonlycount = interp.get_attr(co, "co_kwonlyargcount")?;
    let nkwargs = super::support::int_of(interp, &kwonlycount)?;
    let args = slice(interp, &names, Value::none(), Value::int(nargs))?;
    let mut args = collect(interp, &args)?;
    let kwonlyargs = slice(
        interp,
        &names,
        Value::int(nargs),
        Value::int(nargs + nkwargs),
    )?;
    let kwonlyargs = collect(interp, &kwonlyargs)?;

    nargs += nkwargs;
    let flags = interp.get_attr(co, "co_flags")?;
    let flags = super::support::int_of(interp, &flags)?;
    let mut varargs = Value::none();
    if flags & CO_VARARGS != 0 {
        varargs = getitem(interp, &names, Value::int(nargs))?;
        nargs += 1;
    }
    let mut varkw = Value::none();
    if flags & CO_VARKEYWORDS != 0 {
        varkw = getitem(interp, &names, Value::int(nargs))?;
    }
    args.extend(kwonlyargs);
    Ok((Value::list(args), varargs, varkw))
}

/// `getargs(co)`.
pub(super) fn getargs(interp: &mut Interpreter, co: &Value) -> Result<Value> {
    let (args, varargs, varkw) = getargs_parts(interp, co)?;
    let arguments = global("Arguments")?;
    call(interp, arguments, &[args, varargs, varkw])
}

/// The `_ParameterKind` index of a parameter kind (`None` for an unknown
/// object).
pub(super) fn kind_index(interp: &mut Interpreter, kind: &Value) -> Result<Option<usize>> {
    let generation = super::support::generation()?;
    if let Some(index) = generation.kinds.iter().position(|k| is(k, kind)) {
        return Ok(Some(index));
    }
    for (index, member) in generation.kinds.iter().enumerate() {
        if super::support::eq(interp, kind, member)? {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

pub(super) const POSITIONAL_ONLY: usize = 0;
pub(super) const POSITIONAL_OR_KEYWORD: usize = 1;
pub(super) const VAR_POSITIONAL: usize = 2;
pub(super) const KEYWORD_ONLY: usize = 3;
pub(super) const VAR_KEYWORD: usize = 4;

/// `getfullargspec(func)`.
pub(super) fn getfullargspec(interp: &mut Interpreter, func: &Value) -> Result<Value> {
    let signature_cls = global("Signature")?;
    let sig = match try_except(interp, "Exception", |interp| {
        super::from_callable::signature_from_callable(
            interp,
            func,
            &super::from_callable::Options {
                follow_wrapper_chains: false,
                skip_bound_arg: false,
                globals: Value::none(),
                locals: Value::none(),
                eval_str: false,
                sigcls: signature_cls.clone(),
            },
        )
    })? {
        Ok(sig) => sig,
        Err(err) => {
            // Most of the times 'signature' will raise ValueError.
            // But, it can also raise AttributeError, and, maybe something
            // else. So to be fully backwards compatible, we catch all
            // possible exceptions here, and reraise a TypeError.
            return Err(raise_from(interp, type_error("unsupported callable"), err));
        }
    };

    let mut args = Vec::new();
    let mut varargs = Value::none();
    let mut varkw = Value::none();
    let mut posonlyargs = Vec::new();
    let mut kwonlyargs = Vec::new();
    let annotations = new_dict();
    let mut defaults = Vec::new();
    let kwdefaults = new_dict();

    let return_annotation = interp.get_attr(&sig, "return_annotation")?;
    let sig_empty = interp.get_attr(&sig, "empty")?;
    if !is(&return_annotation, &sig_empty) {
        setitem(
            interp,
            &annotations,
            Value::string("return"),
            return_annotation,
        )?;
    }

    let parameters = interp.get_attr(&sig, "parameters")?;
    let values = call_method(interp, &parameters, "values", &[])?;
    for param in collect(interp, &values)? {
        let kind = interp.get_attr(&param, "kind")?;
        let name = interp.get_attr(&param, "name")?;
        let param_empty = interp.get_attr(&param, "empty")?;
        let generation = super::support::generation()?;
        let index = generation.kinds.iter().position(|k| is(k, &kind));
        match index {
            Some(POSITIONAL_ONLY) => {
                posonlyargs.push(name.clone());
                let default = interp.get_attr(&param, "default")?;
                if !is(&default, &param_empty) {
                    defaults.push(default);
                }
            }
            Some(POSITIONAL_OR_KEYWORD) => {
                args.push(name.clone());
                let default = interp.get_attr(&param, "default")?;
                if !is(&default, &param_empty) {
                    defaults.push(default);
                }
            }
            Some(VAR_POSITIONAL) => varargs = name.clone(),
            Some(KEYWORD_ONLY) => {
                kwonlyargs.push(name.clone());
                let default = interp.get_attr(&param, "default")?;
                if !is(&default, &param_empty) {
                    setitem(interp, &kwdefaults, name.clone(), default)?;
                }
            }
            Some(VAR_KEYWORD) => varkw = name.clone(),
            _ => {}
        }
        let annotation = interp.get_attr(&param, "annotation")?;
        if !is(&annotation, &param_empty) {
            setitem(interp, &annotations, name, annotation)?;
        }
    }

    // compatibility with 'func.__kwdefaults__'
    let kwdefaults = if truthy(interp, &kwdefaults)? {
        kwdefaults
    } else {
        Value::none()
    };
    // compatibility with 'func.__defaults__'
    let defaults = if defaults.is_empty() {
        Value::none()
    } else {
        Value::tuple(defaults)
    };
    posonlyargs.extend(args);
    let full = global("FullArgSpec")?;
    call(
        interp,
        full,
        &[
            Value::list(posonlyargs),
            varargs,
            varkw,
            defaults,
            Value::list(kwonlyargs),
            kwdefaults,
            annotations,
        ],
    )
}

/// `getargvalues(frame)`.
pub(super) fn getargvalues(interp: &mut Interpreter, frame: &Value) -> Result<Value> {
    let code = interp.get_attr(frame, "f_code")?;
    let (args, varargs, varkw) = getargs_parts(interp, &code)?;
    let locals = interp.get_attr(frame, "f_locals")?;
    let arg_info = global("ArgInfo")?;
    call(interp, arg_info, &[args, varargs, varkw, locals])
}

// ---------------------------------------------------------------------------
// formatannotation / formatargvalues
// ---------------------------------------------------------------------------

fn is_word_char(c: char) -> bool {
    c == '_' || pyrust_builtins::string::is_python_alnum(c)
}

/// `re.sub(r'[\w\.]+', lambda m: m.group().removeprefix('typing.'), text)`.
///
/// Text with lone surrogates is scanned by byte, counting every non-ASCII
/// byte as a word character.
pub(super) fn strip_typing_prefixes(text: &str) -> String {
    let plain = text.is_ascii() || !pyrust_core::str_has_surrogates(text);
    let mut out = String::with_capacity(text.len());
    let mut run_start: Option<usize> = None;
    let flush = |start: &mut Option<usize>, end: usize, out: &mut String| {
        if let Some(begin) = start.take() {
            let run = &text[begin..end];
            out.push_str(run.strip_prefix("typing.").unwrap_or(run));
        }
    };
    if plain {
        for (index, c) in text.char_indices() {
            if c == '.' || is_word_char(c) {
                run_start.get_or_insert(index);
            } else {
                flush(&mut run_start, index, &mut out);
                out.push(c);
            }
        }
    } else {
        let bytes = text.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            let b = bytes[index];
            if b == b'.' || b == b'_' || b.is_ascii_alphanumeric() || !b.is_ascii() {
                run_start.get_or_insert(index);
            } else {
                flush(&mut run_start, index, &mut out);
                out.push_str(&text[index..=index]);
            }
            index += 1;
        }
    }
    flush(&mut run_start, text.len(), &mut out);
    out
}

/// `formatannotation(annotation, base_module=None)`.
pub(super) fn formatannotation(
    interp: &mut Interpreter,
    annotation: &Value,
    base_module: &Value,
) -> Result<Value> {
    let module = getattr_or(interp, annotation, "__module__", Value::none())?;
    if super::support::eq(interp, &module, &Value::string("typing"))? {
        let text = repr_of(interp, annotation)?;
        return Ok(Value::string(strip_typing_prefixes(&text)));
    }
    if isinstance_types(interp, annotation, "GenericAlias")? {
        return Ok(Value::string(str_of(interp, annotation)?));
    }
    if isinstance_builtin(interp, annotation, "type")? {
        let module = interp.get_attr(annotation, "__module__")?;
        let builtin_module = super::support::eq(interp, &module, &Value::string("builtins"))?;
        if builtin_module || super::support::eq(interp, &module, base_module)? {
            return interp.get_attr(annotation, "__qualname__");
        }
        let qualname = interp.get_attr(annotation, "__qualname__")?;
        let dotted = interp.eval_binary(module, crate::ast::BinaryOp::Add, Value::string("."))?;
        return interp.eval_binary(dotted, crate::ast::BinaryOp::Add, qualname);
    }
    Ok(Value::string(repr_of(interp, annotation)?))
}

/// `formatannotationrelativeto(object)`: the `_formatannotation` closure,
/// as `functools.partial(formatannotation, base_module=module)`.
pub(super) fn formatannotationrelativeto(
    interp: &mut Interpreter,
    object: &Value,
) -> Result<Value> {
    let module = getattr_or(interp, object, "__module__", Value::none())?;
    let partial = global_attr(interp, "functools", "partial")?;
    let formatter = global("formatannotation")?;
    call_kw(interp, partial, &[formatter], &[("base_module", module)])
}

/// One of `formatargvalues`'s formatting callbacks.
pub(super) enum Formatter {
    /// The source's default (`str` / the lambdas).
    Default,
    Custom(Value),
}

fn add(interp: &mut Interpreter, a: Value, b: Value) -> Result<Value> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(Value::string(format!("{x}{y}")));
    }
    interp.eval_binary(a, crate::ast::BinaryOp::Add, b)
}

/// `formatargvalues(args, varargs, varkw, locals, formatarg=str,
/// formatvarargs=..., formatvarkw=..., formatvalue=...)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn formatargvalues(
    interp: &mut Interpreter,
    args: &Value,
    varargs: &Value,
    varkw: &Value,
    locals: &Value,
    formatarg: &Formatter,
    formatvarargs: &Formatter,
    formatvarkw: &Formatter,
    formatvalue: &Formatter,
) -> Result<Value> {
    let format_value = |interp: &mut Interpreter, value: Value| -> Result<Value> {
        match formatvalue {
            Formatter::Default => {
                let shown = repr_of(interp, &value)?;
                Ok(Value::string(format!("={shown}")))
            }
            Formatter::Custom(f) => call(interp, f.clone(), &[value]),
        }
    };
    let mut specs = Vec::new();
    let count = super::support::len(interp, args)?;
    for i in 0..count {
        let name = getitem(interp, args, Value::int(i))?;
        let formatted_name = match formatarg {
            Formatter::Default => Value::string(str_of(interp, &name)?),
            Formatter::Custom(f) => call(interp, f.clone(), std::slice::from_ref(&name))?,
        };
        let value = getitem(interp, locals, name)?;
        let formatted_value = format_value(interp, value)?;
        specs.push(add(interp, formatted_name, formatted_value)?);
    }
    if truthy(interp, varargs)? {
        let head = match formatvarargs {
            Formatter::Default => add(interp, Value::string("*"), varargs.clone())?,
            Formatter::Custom(f) => call(interp, f.clone(), std::slice::from_ref(varargs))?,
        };
        let value = getitem(interp, locals, varargs.clone())?;
        let tail = format_value(interp, value)?;
        specs.push(add(interp, head, tail)?);
    }
    if truthy(interp, varkw)? {
        let head = match formatvarkw {
            Formatter::Default => add(interp, Value::string("**"), varkw.clone())?,
            Formatter::Custom(f) => call(interp, f.clone(), std::slice::from_ref(varkw))?,
        };
        let value = getitem(interp, locals, varkw.clone())?;
        let tail = format_value(interp, value)?;
        specs.push(add(interp, head, tail)?);
    }
    let joined = call_method(interp, &Value::string(", "), "join", &[Value::list(specs)])?;
    let opened = add(interp, Value::string("("), joined)?;
    add(interp, opened, Value::string(")"))
}

// ---------------------------------------------------------------------------
// getcallargs
// ---------------------------------------------------------------------------

/// `_missing_arguments(f_name, argnames, pos, values)`.
pub(super) fn missing_arguments(
    interp: &mut Interpreter,
    f_name: &Value,
    argnames: &Value,
    pos: bool,
    values: &Value,
) -> PyError {
    match missing_arguments_message(interp, f_name, argnames, pos, values) {
        Ok(msg) => type_error(msg),
        Err(err) => err,
    }
}

fn missing_arguments_message(
    interp: &mut Interpreter,
    f_name: &Value,
    argnames: &Value,
    pos: bool,
    values: &Value,
) -> Result<String> {
    let mut names = Vec::new();
    for name in collect(interp, argnames)? {
        if !contains(interp, values, &name)? {
            names.push(repr_of(interp, &name)?);
        }
    }
    let missing = names.len();
    let s = match missing {
        1 => names[0].clone(),
        2 => format!("{} and {}", names[0], names[1]),
        _ => {
            if missing < 2 {
                return Err(PyError::named(
                    "IndexError",
                    "Replacement index 0 out of range for positional args tuple".to_string(),
                ));
            }
            let tail = format!(", {} and {}", names[missing - 2], names[missing - 1]);
            format!("{}{tail}", names[..missing - 2].join(", "))
        }
    };
    Ok(format!(
        "{}() missing {missing} required {} argument{}: {s}",
        str_of(interp, f_name)?,
        if pos { "positional" } else { "keyword-only" },
        if missing == 1 { "" } else { "s" },
    ))
}

/// `_too_many(f_name, args, kwonly, varargs, defcount, given, values)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn too_many(
    interp: &mut Interpreter,
    f_name: &Value,
    args: &Value,
    kwonly: &Value,
    varargs: &Value,
    defcount: i64,
    given: i64,
    values: &Value,
) -> PyError {
    let message = (|| -> Result<String> {
        let nargs = super::support::len(interp, args)?;
        let atleast = nargs - defcount;
        let mut kwonly_given = 0i64;
        for arg in collect(interp, kwonly)? {
            if contains(interp, values, &arg)? {
                kwonly_given += 1;
            }
        }
        let (plural, sig) = if truthy(interp, varargs)? {
            (atleast != 1, format!("at least {atleast}"))
        } else if defcount != 0 {
            (true, format!("from {atleast} to {nargs}"))
        } else {
            (nargs != 1, nargs.to_string())
        };
        let kwonly_sig = if kwonly_given != 0 {
            format!(
                " positional argument{} (and {kwonly_given} keyword-only argument{})",
                if given != 1 { "s" } else { "" },
                if kwonly_given != 1 { "s" } else { "" },
            )
        } else {
            String::new()
        };
        Ok(format!(
            "{}() takes {sig} positional argument{} but {given}{kwonly_sig} {} given",
            str_of(interp, f_name)?,
            if plural { "s" } else { "" },
            if given == 1 && kwonly_given == 0 {
                "was"
            } else {
                "were"
            },
        ))
    })();
    match message {
        Ok(msg) => type_error(msg),
        Err(err) => err,
    }
}

/// `getcallargs(func, /, *positional, **named)`.
pub(super) fn getcallargs(
    interp: &mut Interpreter,
    func: &Value,
    positional: Vec<Value>,
    named: Vec<(String, Value)>,
) -> Result<Value> {
    let spec = getfullargspec(interp, func)?;
    let parts = crate::builtin_modules::traceback::support::unpack(interp, &spec, 7)?;
    let [
        args,
        varargs,
        varkw,
        defaults,
        kwonlyargs,
        kwonlydefaults,
        _ann,
    ] = <[Value; 7]>::try_from(parts)
        .map_err(|_| PyError::runtime("inspect: bad FullArgSpec".into()))?;
    let f_name = interp.get_attr(func, "__name__")?;
    let arg2value = new_dict();

    let mut positional = positional;
    if ismethod(interp, func)? {
        let this = interp.get_attr(func, "__self__")?;
        if !this.is_none() {
            // implicit 'self' (or 'cls' for classmethods) argument
            positional.insert(0, this);
        }
    }
    let num_pos = positional.len() as i64;
    let args_list = collect(interp, &args)?;
    let num_args = args_list.len() as i64;
    let num_defaults = if truthy(interp, &defaults)? {
        super::support::len(interp, &defaults)?
    } else {
        0
    };

    let n = num_pos.min(num_args) as usize;
    for i in 0..n {
        setitem(
            interp,
            &arg2value,
            args_list[i].clone(),
            positional[i].clone(),
        )?;
    }
    if truthy(interp, &varargs)? {
        setitem(
            interp,
            &arg2value,
            varargs.clone(),
            Value::tuple(positional[n..].to_vec()),
        )?;
    }
    let mut possible = args_list.clone();
    possible.extend(collect(interp, &kwonlyargs)?);
    let possible_kwargs = call_builtin(interp, "set", &[Value::list(possible)])?;
    if truthy(interp, &varkw)? {
        setitem(interp, &arg2value, varkw.clone(), new_dict())?;
    }
    for (kw, value) in named {
        let key = Value::string(kw.as_str());
        if !contains(interp, &possible_kwargs, &key)? {
            if !truthy(interp, &varkw)? {
                let shown = repr_of(interp, &key)?;
                return Err(type_error(format!(
                    "{}() got an unexpected keyword argument {shown}",
                    str_of(interp, &f_name)?
                )));
            }
            let extra = getitem(interp, &arg2value, varkw.clone())?;
            setitem(interp, &extra, key, value)?;
            continue;
        }
        if contains(interp, &arg2value, &key)? {
            let shown = repr_of(interp, &key)?;
            return Err(type_error(format!(
                "{}() got multiple values for argument {shown}",
                str_of(interp, &f_name)?
            )));
        }
        setitem(interp, &arg2value, key, value)?;
    }
    if num_pos > num_args && !truthy(interp, &varargs)? {
        return Err(too_many(
            interp,
            &f_name,
            &args,
            &kwonlyargs,
            &varargs,
            num_defaults,
            num_pos,
            &arg2value,
        ));
    }
    if num_pos < num_args {
        let required = (num_args - num_defaults).max(0) as usize;
        let req = Value::list(args_list[..required.min(args_list.len())].to_vec());
        for arg in &args_list[..required.min(args_list.len())] {
            if !contains(interp, &arg2value, arg)? {
                return Err(missing_arguments(interp, &f_name, &req, true, &arg2value));
            }
        }
        let start = (num_args - num_defaults).max(0) as usize;
        for (i, arg) in args_list.iter().enumerate().skip(start) {
            if !contains(interp, &arg2value, arg)? {
                let default = getitem(interp, &defaults, Value::int((i - start) as i64))?;
                setitem(interp, &arg2value, arg.clone(), default)?;
            }
        }
    }
    let mut missing = 0;
    for kwarg in collect(interp, &kwonlyargs)? {
        if !contains(interp, &arg2value, &kwarg)? {
            if truthy(interp, &kwonlydefaults)? && contains(interp, &kwonlydefaults, &kwarg)? {
                let default = getitem(interp, &kwonlydefaults, kwarg.clone())?;
                setitem(interp, &arg2value, kwarg, default)?;
            } else {
                missing += 1;
            }
        }
    }
    if missing > 0 {
        return Err(missing_arguments(
            interp,
            &f_name,
            &kwonlyargs,
            false,
            &arg2value,
        ));
    }
    Ok(arg2value)
}

// ---------------------------------------------------------------------------
// getclosurevars
// ---------------------------------------------------------------------------

/// `getclosurevars(func)`.
pub(super) fn getclosurevars(interp: &mut Interpreter, func: &Value) -> Result<Value> {
    let mut func = func.clone();
    if ismethod(interp, &func)? {
        func = interp.get_attr(&func, "__func__")?;
    }
    if !isfunction(interp, &func)? {
        let shown = repr_of(interp, &func)?;
        return Err(type_error(format!("{shown} is not a Python function")));
    }

    let code = interp.get_attr(&func, "__code__")?;
    // Nonlocal references are named in co_freevars and resolved
    // by looking them up in __closure__ by positional index
    let closure = interp.get_attr(&func, "__closure__")?;
    let nonlocal_vars = new_dict();
    if !closure.is_none() {
        let freevars = interp.get_attr(&code, "co_freevars")?;
        let freevars = collect(interp, &freevars)?;
        let cells = collect(interp, &closure)?;
        for (var, cell) in freevars.into_iter().zip(cells) {
            let contents = interp.get_attr(&cell, "cell_contents")?;
            setitem(interp, &nonlocal_vars, var, contents)?;
        }
    }

    // Global and builtin references are named in co_names and resolved
    // by looking them up in __globals__ or __builtins__
    let global_ns = interp.get_attr(&func, "__globals__")?;
    let builtins_dict = {
        let builtins = global("builtins")?;
        interp.get_attr(&builtins, "__dict__")?
    };
    let mut builtin_ns = call_method(
        interp,
        &global_ns,
        "get",
        &[Value::string("__builtins__"), builtins_dict],
    )?;
    if ismodule(interp, &builtin_ns)? {
        builtin_ns = interp.get_attr(&builtin_ns, "__dict__")?;
    }
    let global_vars = new_dict();
    let builtin_vars = new_dict();
    let unbound_names = call_builtin(interp, "set", &[])?;
    let names = interp.get_attr(&code, "co_names")?;
    for name in collect(interp, &names)? {
        if matches!(name.as_str(), Some("None" | "True" | "False")) {
            // Because these used to be builtins instead of keywords, they
            // may still show up as name references. We ignore them.
            continue;
        }
        match try_except(interp, "KeyError", |interp| {
            getitem(interp, &global_ns, name.clone())
        })? {
            Ok(value) => setitem(interp, &global_vars, name, value)?,
            Err(_) => match try_except(interp, "KeyError", |interp| {
                getitem(interp, &builtin_ns, name.clone())
            })? {
                Ok(value) => setitem(interp, &builtin_vars, name, value)?,
                Err(_) => {
                    call_method(interp, &unbound_names, "add", &[name])?;
                }
            },
        }
    }
    let closure_vars = global("ClosureVars")?;
    call(
        interp,
        closure_vars,
        &[nonlocal_vars, global_vars, builtin_vars, unbound_names],
    )
}
