// `http` package module — 100% native Rust port of CPython 3.12.3's
// `Lib/http/__init__.py` (issues #3207, #3507).
//
// `Lib/http/__init__.py` defines `HTTPStatus` (`@_simple_enum(IntEnum)`) and
// `HTTPMethod` (`@_simple_enum(StrEnum)`).  `post_load_init` does the same
// here: it builds the plain class bodies (docstring, `__new__`, the
// `is_*` properties, and the tuple-valued members taken from `http/docs.rs`)
// with `type()`, then runs them through the native `enum._simple_enum`
// decorator, so the resulting enums are exactly what CPython's decorator
// produces.  No Python source is injected.  Submodules (`client`, `server`,
// `cookies`, `cookiejar`) are loaded lazily on explicit import, matching
// CPython 3.12.
//
// Reference: CPython 3.12 `Lib/http/__init__.py`,
// <https://docs.python.org/3/library/http.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::json::args::{Sig, bind, type_error};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

#[path = "http/docs.rs"]
mod docs;

const SIG_STATUS_NEW: Sig = Sig {
    qualname: "HTTPStatus.__new__",
    params: &["cls", "value", "phrase", "description"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};
const SIG_METHOD_NEW: Sig = Sig {
    qualname: "HTTPMethod.__new__",
    params: &["cls", "value", "description"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SIG_SELF: Sig = Sig {
    qualname: "HTTPStatus.is_status_class",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

fn call(interp: &mut Interpreter, func: Value, args: Vec<Value>) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(func, &expanded)
}

fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `int.__new__` / `str.__new__` of a builtin type called with `(cls, value)`.
fn base_new(interp: &mut Interpreter, type_name: &str, cls: Value, value: Value) -> Result<Value> {
    let base = builtin(interp, type_name)?;
    let new = interp.get_attr(&base, "__new__")?;
    call(interp, new, vec![cls, value])
}

/// `100 <= self <= 199`-style range test on the status's integer value.
fn in_range(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    low: i64,
    high: i64,
) -> Result<Value> {
    let mut bound = bind(&SIG_SELF, args)?;
    let this = bound.take_or_none(0);
    let int_type = builtin(interp, "int")?;
    let number = call(interp, int_type, vec![this])?;
    let ValueKind::Int(code) = number.kind() else {
        return Err(type_error("HTTPStatus value is not an int"));
    };
    Ok(Value::bool_((low..=high).contains(&code)))
}

/// Pop a native helper off the module so only the class bodies keep it.
fn take_helper(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow_mut()
        .attrs
        .shift_remove(name)
        .ok_or_else(|| PyError::runtime(format!("http: missing helper {name}")))
}

/// `property(fget)` over a native function.
fn property_of(interp: &mut Interpreter, getter: Value) -> Result<Value> {
    let property = builtin(interp, "property")?;
    call(interp, property, vec![getter])
}

/// `staticmethod(func)`: the plain-function `__new__` of a class body is
/// wrapped by `type.__new__` in CPython; here it is done explicitly.
fn static_of(interp: &mut Interpreter, func: Value) -> Result<Value> {
    let staticmethod = builtin(interp, "staticmethod")?;
    call(interp, staticmethod, vec![func])
}

/// `type(name, (), body)` followed by `_simple_enum(base)(cls)`.
fn build_enum(
    interp: &mut Interpreter,
    simple_enum: &Value,
    base: &Value,
    name: &str,
    body: Vec<(Value, Value)>,
) -> Result<Value> {
    let namespace = Value::dict(crate::value::PyDict::default());
    for (key, value) in body {
        interp.dict_set_value(&namespace, key, value)?;
    }
    let type_type = builtin(interp, "type")?;
    let plain = call(
        interp,
        type_type,
        vec![Value::string(name), Value::tuple(Vec::new()), namespace],
    )?;
    let decorator = call(interp, simple_enum.clone(), vec![base.clone()])?;
    call(interp, decorator, vec![plain])
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // `from enum import StrEnum, IntEnum, _simple_enum`
    let enum_mod = interp.load_module("enum")?;
    let str_enum = interp.get_attr(&enum_mod, "StrEnum")?;
    let int_enum = interp.get_attr(&enum_mod, "IntEnum")?;
    let simple_enum = interp.get_attr(&enum_mod, "_simple_enum")?;

    let key = |name: &str| Value::string(name);

    // class HTTPStatus: __doc__, __new__, is_* properties, members.
    let mut body = vec![
        (key("__module__"), Value::string("http")),
        (key("__doc__"), Value::string(docs::STATUS_DOC)),
        (key("__qualname__"), Value::string("HTTPStatus")),
    ];
    let status_new = take_helper(module, "_http_status_new")?;
    body.push((key("__new__"), static_of(interp, status_new)?));
    for (name, helper) in [
        ("is_informational", "_http_is_informational"),
        ("is_success", "_http_is_success"),
        ("is_redirection", "_http_is_redirection"),
        ("is_client_error", "_http_is_client_error"),
        ("is_server_error", "_http_is_server_error"),
    ] {
        let getter = take_helper(module, helper)?;
        body.push((key(name), property_of(interp, getter)?));
    }
    for &(name, code, phrase, description) in docs::STATUSES {
        body.push((
            key(name),
            Value::tuple(vec![
                Value::int(code),
                Value::string(phrase),
                Value::string(description),
            ]),
        ));
    }
    let status = build_enum(interp, &simple_enum, &int_enum, "HTTPStatus", body)?;

    // class HTTPMethod: __doc__, __new__, __repr__, members.
    let mut body = vec![
        (key("__module__"), Value::string("http")),
        (key("__doc__"), Value::string(docs::METHOD_DOC)),
        (key("__qualname__"), Value::string("HTTPMethod")),
    ];
    let method_new = take_helper(module, "_http_method_new")?;
    body.push((key("__new__"), static_of(interp, method_new)?));
    body.push((
        key("__repr__"),
        Value::fresh_builtin_function("http.HTTPMethod.__repr__"),
    ));
    for &(name, value, description) in docs::METHODS {
        body.push((
            key(name),
            Value::tuple(vec![Value::string(value), Value::string(description)]),
        ));
    }
    let method = build_enum(interp, &simple_enum, &str_enum, "HTTPMethod", body)?;

    let mut m = module.borrow_mut();
    m.insert_attr(
        "__all__".to_string(),
        Value::list(vec![
            Value::string("HTTPStatus"),
            Value::string("HTTPMethod"),
        ]),
    );
    m.insert_attr("StrEnum".to_string(), str_enum);
    m.insert_attr("IntEnum".to_string(), int_enum);
    m.insert_attr("_simple_enum".to_string(), simple_enum);
    m.insert_attr("HTTPStatus".to_string(), status);
    m.insert_attr("HTTPMethod".to_string(), method);
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::none(),
    }

    /// `HTTPStatus.__new__(cls, value, phrase, description='')`.
    fn _http_status_new(args) -> Result<Value> {
        let mut bound = bind(&SIG_STATUS_NEW, args)?;
        let cls = bound.take_or_none(0);
        let value = bound.take_or_none(1);
        let phrase = bound.take_or_none(2);
        let description = bound.take_or(3, || Value::string(""));
        let obj = base_new(_interp, "int", cls, value.clone())?;
        _interp.assign_attr(obj.clone(), "_value_", value)?;
        _interp.assign_attr(obj.clone(), "phrase", phrase)?;
        _interp.assign_attr(obj.clone(), "description", description)?;
        Ok(obj)
    }

    /// `HTTPMethod.__new__(cls, value, description)`.
    fn _http_method_new(args) -> Result<Value> {
        let mut bound = bind(&SIG_METHOD_NEW, args)?;
        let cls = bound.take_or_none(0);
        let value = bound.take_or_none(1);
        let description = bound.take_or_none(2);
        let obj = base_new(_interp, "str", cls, value.clone())?;
        _interp.assign_attr(obj.clone(), "_value_", value)?;
        _interp.assign_attr(obj.clone(), "description", description)?;
        Ok(obj)
    }

    /// `HTTPMethod.__repr__`: `"<%s.%s>" % (self.__class__.__name__, self._name_)`.
    #[py_name = "HTTPMethod.__repr__"]
    fn http_method_repr(args) -> Result<Value> {
        let mut bound = bind(&SIG_SELF, args)?;
        let this = bound.take_or_none(0);
        let class = _interp.get_attr(&this, "__class__")?;
        let class_name = _interp.get_attr(&class, "__name__")?;
        let name = _interp.get_attr(&this, "_name_")?;
        Ok(Value::string(format!(
            "<{}.{}>",
            class_name.as_str().unwrap_or_default(),
            name.as_str().unwrap_or_default()
        )))
    }

    fn _http_is_informational(args) -> Result<Value> {
        in_range(_interp, args, 100, 199)
    }

    fn _http_is_success(args) -> Result<Value> {
        in_range(_interp, args, 200, 299)
    }

    fn _http_is_redirection(args) -> Result<Value> {
        in_range(_interp, args, 300, 399)
    }

    fn _http_is_client_error(args) -> Result<Value> {
        in_range(_interp, args, 400, 499)
    }

    fn _http_is_server_error(args) -> Result<Value> {
        in_range(_interp, args, 500, 599)
    }
}
