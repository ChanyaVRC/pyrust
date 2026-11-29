//! `SectionProxy` and `ConverterMapping`.
//!
//! As in CPython, a proxy carries one `functools.partial` instance
//! attribute per converter (`proxy.getint`, `proxy.getlist`, ...) and the
//! converter mapping installs `get<name>` partials on the parser and every
//! proxy when a converter is added.

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::args::{self, bind};
use super::dispatch::{Id, Resolved, resolve};
use super::interpolation::callable;
use super::parser;
use super::scan;
use super::support::{
    PyIter, add, attr, call, call_builtin, call_kw, call_kw_extra, call_method, delitem, format_of,
    frame, generation_for, getitem, is_stock, positional, set_attr, setitem, truthy, try_except,
    type_str, value_error,
};

/// `'get' + key`.
fn getter_name(interp: &mut Interpreter, key: &Value) -> Result<Value> {
    add(interp, &Value::string("get"), key)
}

/// `getattr(obj, name)`.
fn getattr(interp: &mut Interpreter, obj: &Value, name: &Value) -> Result<Value> {
    match name.as_str() {
        Some(name) => interp.get_attr(obj, name),
        None => call_builtin(interp, "getattr", &[obj.clone(), name.clone()]),
    }
}

/// `setattr(obj, name, value)`.
fn setattr(interp: &mut Interpreter, obj: &Value, name: &Value, value: Value) -> Result<()> {
    match name.as_str() {
        Some(name) => set_attr(interp, obj, name, value),
        None => {
            call_builtin(interp, "setattr", &[obj.clone(), name.clone(), value])?;
            Ok(())
        }
    }
}

/// `functools.partial(func, **kw)` through the module's `functools`.
fn partial(
    interp: &mut Interpreter,
    this: &Value,
    func: Value,
    kw: &[(&str, Value)],
) -> Result<Value> {
    let generation = generation_for(this)?;
    let functools = generation.global("functools")?;
    let partial = interp.get_attr(&functools, "partial")?;
    call_kw(interp, partial, &[func], kw)
}

// --- SectionProxy ------------------------------------------------------------------------

/// `SectionProxy.__init__(self, parser, name)`.
pub(super) fn sp_init(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_INIT, a)?;
    let this = b.or_none(0);
    let parser = b.or_none(1);
    let name = b.or_none(2);
    set_attr(interp, &this, "_parser", parser.clone())?;
    set_attr(interp, &this, "_name", name)?;
    let converters = interp.get_attr(&parser, "converters")?;
    let convs = PyIter::new(interp, &converters)?;
    while let Some(conv) = convs.next(interp)? {
        let key = getter_name(interp, &conv)?;
        let get = interp.get_attr(&this, "get")?;
        let implementation = getattr(interp, &parser, &key)?;
        let getter = partial(interp, &this, get, &[("_impl", implementation)])?;
        setattr(interp, &this, &key, getter)?;
    }
    Ok(Value::none())
}

/// `SectionProxy.__repr__(self)`.
pub(super) fn sp_repr(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_REPR, a)?;
    let this = b.or_none(0);
    let name = attr(interp, &this, "_name")?;
    Ok(Value::string(format!(
        "<Section: {}>",
        format_of(interp, &name)?
    )))
}

fn parser_and_name(interp: &mut Interpreter, this: &Value) -> Result<(Value, Value)> {
    let parser = attr(interp, this, "_parser")?;
    let name = attr(interp, this, "_name")?;
    Ok((parser, name))
}

/// `SectionProxy.__getitem__(self, key)`.
pub(super) fn sp_getitem(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_GETITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    let (parser, name) = parser_and_name(interp, &this)?;
    let present = parser::call_has_option(interp, &parser, &name, &key)?;
    if !truthy(interp, &present)? {
        return Err(PyError::key_error(key));
    }
    let (parser, name) = parser_and_name(interp, &this)?;
    parser::call_get(interp, &parser, &name, &key, Vec::new())
}

/// `SectionProxy.__setitem__(self, key, value)`.
pub(super) fn sp_setitem(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_SETITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    let value = b.or_none(2);
    let parser = attr(interp, &this, "_parser")?;
    parser::call_validate(
        interp,
        &parser,
        &[("option", key.clone()), ("value", value.clone())],
    )?;
    let (parser, name) = parser_and_name(interp, &this)?;
    parser::call_set(interp, &parser, &name, &key, value)
}

/// `SectionProxy.__delitem__(self, key)`.
pub(super) fn sp_delitem(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_DELITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    let (parser, name) = parser_and_name(interp, &this)?;
    let present = parser::call_has_option(interp, &parser, &name, &key)?;
    let removed = if truthy(interp, &present)? {
        let (parser, name) = parser_and_name(interp, &this)?;
        let removed = parser::call_remove_option(interp, &parser, &name, &key)?;
        truthy(interp, &removed)?
    } else {
        false
    };
    if !removed {
        return Err(PyError::key_error(key));
    }
    Ok(Value::none())
}

/// `SectionProxy.__contains__(self, key)`.
pub(super) fn sp_contains(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_CONTAINS, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    let (parser, name) = parser_and_name(interp, &this)?;
    parser::call_has_option(interp, &parser, &name, &key)
}

/// `self._options()`.
fn call_options(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    match resolve(interp, this, "_options")? {
        Resolved::Native(Id::SpOptions) => options_impl(interp, this),
        other => {
            let callee = callable(interp, this, "_options", other)?;
            call(interp, callee, &[])
        }
    }
}

/// `SectionProxy.__len__(self)`.
pub(super) fn sp_len(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_LEN, a)?;
    let this = b.or_none(0);
    let options = call_options(interp, &this)?;
    super::support::len_of(interp, &options)
}

/// `SectionProxy.__iter__(self)`: `self._options().__iter__()`.
pub(super) fn sp_iter(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_ITER, a)?;
    let this = b.or_none(0);
    let options = call_options(interp, &this)?;
    call_method(interp, &options, "__iter__", &[])
}

fn options_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let _frame = frame(interp)?;
    let (parser, name) = parser_and_name(interp, this)?;
    let default_section = attr(interp, &parser, "default_section")?;
    if super::support::not_equals(interp, &name, &default_section)? {
        let (parser, name) = parser_and_name(interp, this)?;
        parser::call_options(interp, &parser, &name)
    } else {
        let parser = attr(interp, this, "_parser")?;
        parser::call_defaults(interp, &parser)
    }
}

/// `SectionProxy._options(self)`.
pub(super) fn sp_options(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::SP_OPTIONS, a)?;
    let this = b.or_none(0);
    options_impl(interp, &this)
}

/// `SectionProxy.parser` (property).
pub(super) fn sp_parser(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_PARSER, a)?;
    let this = b.or_none(0);
    attr(interp, &this, "_parser")
}

/// `SectionProxy.name` (property).
pub(super) fn sp_name(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_NAME, a)?;
    let this = b.or_none(0);
    attr(interp, &this, "_name")
}

/// `SectionProxy.get(self, option, fallback=None, *, raw=False, vars=None,
/// _impl=None, **kwargs)`.
pub(super) fn sp_get(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::SP_GET, a)?;
    let this = b.or_none(0);
    let option = b.or_none(1);
    let fallback = b.or_none(2);
    let raw = b.or(3, || Value::bool_(false));
    let vars = b.or_none(4);
    let implementation = b.or_none(5);
    let kwargs = std::mem::take(&mut b.var_kw);
    let kw = [("raw", raw), ("vars", vars), ("fallback", fallback)];
    if !truthy(interp, &implementation)? {
        // _impl = self._parser.get
        let parser = attr(interp, &this, "_parser")?;
        if let Resolved::Native(Id::Get) = resolve(interp, &parser, "get")? {
            let name = attr(interp, &this, "_name")?;
            let mut call_args = positional(&[parser, name, option]);
            for (key, value) in kw
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.clone()))
                .chain(kwargs)
            {
                call_args.push(ExpandedCallArg {
                    name: Some(key),
                    value,
                });
            }
            return parser::get_entry(interp, &call_args);
        }
        let implementation = interp.get_attr(&parser, "get")?;
        let name = attr(interp, &this, "_name")?;
        return call_kw_extra(interp, implementation, &[name, option], &kw, &kwargs);
    }
    let name = attr(interp, &this, "_name")?;
    call_kw_extra(interp, implementation, &[name, option], &kw, &kwargs)
}

// --- ConverterMapping ----------------------------------------------------------------------

/// `ConverterMapping.__init__(self, parser)`.
pub(super) fn cm_init(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::CM_INIT, a)?;
    let this = b.or_none(0);
    let parser = b.or_none(1);
    set_attr(interp, &this, "_parser", parser)?;
    set_attr(interp, &this, "_data", super::support::new_dict())?;
    let owner = attr(interp, &this, "_parser")?;
    let names = call_builtin(interp, "dir", &[owner])?;
    let names = PyIter::new(interp, &names)?;
    while let Some(getter) = names.next(interp)? {
        let pattern = attr(interp, &this, "GETTERCRE")?;
        let name = match getter.as_str() {
            Some(text) if is_stock(&pattern, |g| &g.gettercre) => {
                scan::match_getter(text).map(Value::string)
            }
            _ => {
                let m = call_method(interp, &pattern, "match", std::slice::from_ref(&getter))?;
                if truthy(interp, &m)? {
                    Some(call_method(interp, &m, "group", &[Value::string("name")])?)
                } else {
                    None
                }
            }
        };
        let Some(name) = name else {
            continue;
        };
        let owner = attr(interp, &this, "_parser")?;
        let found = getattr(interp, &owner, &getter)?;
        let is_callable = call_builtin(interp, "callable", &[found])?;
        if !truthy(interp, &is_callable)? {
            continue;
        }
        let data = attr(interp, &this, "_data")?;
        setitem(interp, &data, name, Value::none())?;
    }
    Ok(Value::none())
}

/// `ConverterMapping.__getitem__(self, key)`.
pub(super) fn cm_getitem(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::CM_GETITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    let data = attr(interp, &this, "_data")?;
    getitem(interp, &data, &key)
}

/// `ConverterMapping.__setitem__(self, key, value)`.
pub(super) fn cm_setitem(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::CM_SETITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    let value = b.or_none(2);
    let k = match try_except(
        interp,
        |interp| getter_name(interp, &key),
        |_, err| err.class_name_is("TypeError"),
    )? {
        Ok(k) => k,
        Err(type_err) => {
            let shown = format_of(interp, &key)?;
            let kind = type_str(interp, &key)?;
            let exc = value_error(format!("Incompatible key: {shown} (type: {kind})"));
            return Err(super::support::chain(interp, exc, type_err, false));
        }
    };
    if super::support::equals(interp, &k, &Value::string("get"))? {
        return Err(value_error("Incompatible key: cannot use \"\" as a name"));
    }
    let data = attr(interp, &this, "_data")?;
    setitem(interp, &data, key, value.clone())?;
    // func = functools.partial(self._parser._get_conv, conv=value)
    let owner = attr(interp, &this, "_parser")?;
    let get_conv = interp.get_attr(&owner, "_get_conv")?;
    let func = partial(interp, &this, get_conv, &[("conv", value.clone())])?;
    set_attr(interp, &func, "converter", value)?;
    let owner = attr(interp, &this, "_parser")?;
    setattr(interp, &owner, &k, func.clone())?;
    // for proxy in self._parser.values():
    let owner = attr(interp, &this, "_parser")?;
    let values = call_method(interp, &owner, "values", &[])?;
    let proxies = PyIter::new(interp, &values)?;
    while let Some(proxy) = proxies.next(interp)? {
        let get = interp.get_attr(&proxy, "get")?;
        let getter = partial(interp, &this, get, &[("_impl", func.clone())])?;
        setattr(interp, &proxy, &k, getter)?;
    }
    Ok(Value::none())
}

/// `ConverterMapping.__delitem__(self, key)`.
pub(super) fn cm_delitem(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::CM_DELITEM, a)?;
    let this = b.or_none(0);
    let key = b.or_none(1);
    // k = 'get' + (key or None)
    let operand = if truthy(interp, &key)? {
        key.clone()
    } else {
        Value::none()
    };
    let k = match try_except(
        interp,
        |interp| getter_name(interp, &operand),
        |_, err| err.class_name_is("TypeError"),
    )? {
        Ok(k) => k,
        Err(type_err) => {
            return Err(super::support::chain(
                interp,
                PyError::key_error(key),
                type_err,
                false,
            ));
        }
    };
    let data = attr(interp, &this, "_data")?;
    delitem(interp, &data, key)?;
    // for inst in itertools.chain((self._parser,), self._parser.values()):
    let owner = attr(interp, &this, "_parser")?;
    let values = call_method(interp, &owner, "values", &[])?;
    let mut targets = vec![owner];
    let rest = PyIter::new(interp, &values)?;
    let mut first = true;
    loop {
        let inst = if first {
            first = false;
            targets.pop()
        } else {
            rest.next(interp)?
        };
        let Some(inst) = inst else {
            break;
        };
        let k = k.clone();
        try_except(
            interp,
            |interp| match k.as_str() {
                Some(name) => interp.delete_attr(inst.clone(), name),
                None => call_builtin(interp, "delattr", &[inst.clone(), k.clone()]).map(|_| ()),
            },
            |_, err| err.class_name_is("AttributeError"),
        )?
        .ok();
    }
    Ok(Value::none())
}

/// `ConverterMapping.__iter__(self)`: `iter(self._data)`.
pub(super) fn cm_iter(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::CM_ITER, a)?;
    let this = b.or_none(0);
    let data = attr(interp, &this, "_data")?;
    call_builtin(interp, "iter", &[data])
}

/// `ConverterMapping.__len__(self)`: `len(self._data)`.
pub(super) fn cm_len(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::CM_LEN, a)?;
    let this = b.or_none(0);
    let data = attr(interp, &this, "_data")?;
    super::support::len_of(interp, &data)
}
