//! The functions and the methods of `Lib/email/_policybase.py`.
//!
//! As in the source, the module-level names the code reads (`header`,
//! `_charset`, `_has_surrogates`) are read from the module namespace at call
//! time, so patched globals behave as in CPython.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::ast::BinaryOp;
use crate::builtin_modules::email_parseaddr::support::{
    binop, getitem, join_value, percent, slice, test,
};
use crate::builtin_modules::email_policy::support::{
    call, call_kw, class_name, hasattr, invalid_keyword, is_str, method, object_setattr,
    raise_object, repr_of, s, text_of, to_str, truthy, tuple, unpack,
};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `header`, `_charset` and `_has_surrogates` through its module namespace
//     at call time.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module only, no user data.
pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

/// Remember the module whose globals the functions read.
pub(super) fn install(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// A global of the `email._policybase` module, read when the source reads it.
fn global(name: &str) -> Result<Value> {
    let module = MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("email._policybase: module is not initialised".into()))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `_has_surrogates(value)`.
fn has_surrogates(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let function = global("_has_surrogates")?;
    let result = call(interp, function, std::slice::from_ref(value))?;
    truthy(interp, &result)
}

/// `header.Header(value, *, charset=..., header_name=name)`.
fn make_header(
    interp: &mut Interpreter,
    value: &Value,
    unknown8bit: bool,
    name: &Value,
) -> Result<Value> {
    let module = global("header")?;
    let class = interp.get_attr(&module, "Header")?;
    if unknown8bit {
        let charset_module = global("_charset")?;
        let charset = interp.get_attr(&charset_module, "UNKNOWN8BIT")?;
        call_kw(
            interp,
            class,
            std::slice::from_ref(value),
            &[("charset", charset), ("header_name", name.clone())],
        )
    } else {
        call_kw(
            interp,
            class,
            std::slice::from_ref(value),
            &[("header_name", name.clone())],
        )
    }
}

// ---------------------------------------------------------------------------
// _PolicyBase
// ---------------------------------------------------------------------------

/// `_PolicyBase.__init__(self, **kw)`.
pub(crate) fn policy_init(
    interp: &mut Interpreter,
    this: &Value,
    kw: &IndexMap<String, Value>,
) -> Result<Value> {
    for (name, value) in kw {
        if hasattr(interp, this, name)? {
            object_setattr(interp, this, name, value.clone())?;
        } else {
            return Err(invalid_keyword(interp, this, name));
        }
    }
    Ok(Value::none())
}

/// The `(name, value)` pairs of `obj.__dict__.items()`.
fn dict_items(interp: &mut Interpreter, obj: &Value) -> Result<Vec<(Value, Value)>> {
    let dict = interp.get_attr(obj, "__dict__")?;
    let items = method(interp, &dict, "items", &[])?;
    let pairs = interp.collect_iterable(&items)?;
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let mut two = unpack(interp, &pair, 2)?.into_iter();
        let key = two.next().unwrap_or_else(Value::none);
        let value = two.next().unwrap_or_else(Value::none);
        out.push((key, value));
    }
    Ok(out)
}

/// `_PolicyBase.__repr__(self)`.
pub(crate) fn policy_repr(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let mut args = Vec::new();
    for (name, value) in dict_items(interp, this)? {
        let name = to_str(interp, &name)?;
        let name = text_of(&name).map(|t| t.into_owned()).unwrap_or_default();
        args.push(format!("{name}={}", repr_of(interp, &value)?));
    }
    let class = class_name(interp, this)?;
    let class = to_str(interp, &class)?;
    let class = text_of(&class).map(|t| t.into_owned()).unwrap_or_default();
    Ok(s(&format!("{class}({})", args.join(", "))))
}

/// `_PolicyBase.clone(self, **kw)`.
pub(crate) fn policy_clone(
    interp: &mut Interpreter,
    this: &Value,
    kw: &IndexMap<String, Value>,
) -> Result<Value> {
    let class = interp.get_attr(this, "__class__")?;
    let new = interp.get_attr(&class, "__new__")?;
    let newpolicy = call(interp, new, std::slice::from_ref(&class))?;
    for (attr, value) in dict_items(interp, this)? {
        let attr = text_of(&attr).map(|t| t.into_owned()).unwrap_or_default();
        object_setattr(interp, &newpolicy, &attr, value)?;
    }
    for (attr, value) in kw {
        if !hasattr(interp, this, attr)? {
            return Err(invalid_keyword(interp, this, attr));
        }
        object_setattr(interp, &newpolicy, attr, value.clone())?;
    }
    Ok(newpolicy)
}

/// `_PolicyBase.__setattr__(self, name, value)`.
pub(crate) fn policy_setattr(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
) -> Result<Value> {
    let exists = match text_of(name) {
        Some(text) => hasattr(interp, this, &text)?,
        None => false,
    };
    let class = class_name(interp, this)?;
    let class = repr_of(interp, &class)?;
    let name = repr_of(interp, name)?;
    let message = if exists {
        format!("{class} object attribute {name} is read-only")
    } else {
        format!("{class} object has no attribute {name}")
    };
    Err(PyError::named("AttributeError", message))
}

/// `_PolicyBase.__add__(self, other)`.
pub(crate) fn policy_add(interp: &mut Interpreter, this: &Value, other: &Value) -> Result<Value> {
    let items = dict_items(interp, other)?;
    let mut kw = Vec::with_capacity(items.len());
    for (key, value) in items {
        let Some(key) = text_of(&key).map(|t| t.into_owned()) else {
            return Err(PyError::named("TypeError", "keywords must be strings"));
        };
        kw.push((key, value));
    }
    let clone = interp.get_attr(this, "clone")?;
    let kw_ref: Vec<(&str, Value)> = kw.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    call_kw(interp, clone, &[], &kw_ref)
}

// ---------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------

/// `Policy.handle_defect(self, obj, defect)`.
pub(crate) fn handle_defect(
    interp: &mut Interpreter,
    this: &Value,
    obj: &Value,
    defect: &Value,
) -> Result<Value> {
    let raise = interp.get_attr(this, "raise_on_defect")?;
    if truthy(interp, &raise)? {
        return Err(raise_object(interp, defect.clone()));
    }
    let register = interp.get_attr(this, "register_defect")?;
    call(interp, register, &[obj.clone(), defect.clone()])?;
    Ok(Value::none())
}

/// `Policy.register_defect(self, obj, defect)`.
pub(crate) fn register_defect(
    interp: &mut Interpreter,
    obj: &Value,
    defect: &Value,
) -> Result<Value> {
    let defects = interp.get_attr(obj, "defects")?;
    method(interp, &defects, "append", std::slice::from_ref(defect))?;
    Ok(Value::none())
}

/// The body of an `@abstractmethod`: `raise NotImplementedError`.
pub(crate) fn not_implemented() -> PyError {
    PyError::named("NotImplementedError", "")
}

// ---------------------------------------------------------------------------
// Compat32
// ---------------------------------------------------------------------------

/// `Compat32._sanitize_header(self, name, value)`.
pub(crate) fn sanitize_header(
    interp: &mut Interpreter,
    name: &Value,
    value: &Value,
) -> Result<Value> {
    if !is_str(value) {
        // Assume it is already a header object.
        return Ok(value.clone());
    }
    if has_surrogates(interp, value)? {
        return make_header(interp, value, true, name);
    }
    Ok(value.clone())
}

/// `name, value = sourcelines[0].split(':', 1); value = value.lstrip(' \t') +
/// ''.join(sourcelines[1:]); return (name, value.rstrip('\r\n'))`.
pub(crate) fn header_source_parse(interp: &mut Interpreter, sourcelines: &Value) -> Result<Value> {
    let first = getitem(interp, sourcelines, &Value::int(0))?;
    let parts = method(interp, &first, "split", &[s(":"), Value::int(1)])?;
    let mut two = unpack(interp, &parts, 2)?.into_iter();
    let name = two.next().unwrap_or_else(Value::none);
    let value = two.next().unwrap_or_else(Value::none);
    let value = method(interp, &value, "lstrip", &[s(" \t")])?;
    let rest = slice(interp, sourcelines, Some(1), None)?;
    let rest = join_value(interp, "", &rest)?;
    let value = binop(interp, &value, BinaryOp::Add, &rest)?;
    let value = method(interp, &value, "rstrip", &[s("\r\n")])?;
    Ok(tuple(vec![name, value]))
}

/// `Compat32._fold(self, name, value, sanitize)`.
pub(crate) fn compat32_fold(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
    value: &Value,
    sanitize: bool,
) -> Result<Value> {
    let mut parts: Vec<Value> = Vec::new();
    parts.push(percent(interp, "%s: ", vec![name.clone()])?);
    let header = if is_str(value) {
        if has_surrogates(interp, value)? {
            if sanitize {
                Some(make_header(interp, value, true, name)?)
            } else {
                // If we have raw 8bit data in a byte string, we have no idea
                // what the encoding is.  There is no safe way to split this
                // string.  If it's ascii-subset, then we could do a normal
                // ascii split, but if it's multibyte then we could break the
                // string.  There's no way to know so the least harm seems to
                // be to not split the string and risk it being too long.
                parts.push(value.clone());
                None
            }
        } else {
            Some(make_header(interp, value, false, name)?)
        }
    } else {
        // Assume it is a Header-like object.
        Some(value.clone())
    };
    let linesep = interp.get_attr(this, "linesep")?;
    if let Some(header) = header {
        // The Header class interprets a value of None for maxlinelen as the
        // default value of 78, as recommended by RFC 2822.
        let mut maxlinelen = Value::int(0);
        let max_line_length = interp.get_attr(this, "max_line_length")?;
        if !max_line_length.is_none() {
            maxlinelen = max_line_length;
        }
        let encode = interp.get_attr(&header, "encode")?;
        let encoded = call_kw(
            interp,
            encode,
            &[],
            &[("linesep", linesep.clone()), ("maxlinelen", maxlinelen)],
        )?;
        parts.push(encoded);
    }
    parts.push(linesep);
    let joined = method(interp, &s(""), "join", &[Value::list(parts)])?;
    Ok(joined)
}

/// `Compat32.fold(self, name, value)`.
pub(crate) fn compat32_fold_entry(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
    value: &Value,
) -> Result<Value> {
    let fold = interp.get_attr(this, "_fold")?;
    call_kw(
        interp,
        fold,
        &[name.clone(), value.clone()],
        &[("sanitize", Value::bool_(true))],
    )
}

/// `Compat32.fold_binary(self, name, value)`.
pub(crate) fn compat32_fold_binary(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
    value: &Value,
) -> Result<Value> {
    let cte_type = interp.get_attr(this, "cte_type")?;
    let sanitize = test(interp, &cte_type, BinaryOp::Eq, &s("7bit"))?;
    let fold = interp.get_attr(this, "_fold")?;
    let folded = call_kw(
        interp,
        fold,
        &[name.clone(), value.clone()],
        &[("sanitize", Value::bool_(sanitize))],
    )?;
    method(
        interp,
        &folded,
        "encode",
        &[s("ascii"), s("surrogateescape")],
    )
}

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

/// `_append_doc(doc, added_doc)`.
pub(crate) fn append_doc(
    interp: &mut Interpreter,
    doc: &Value,
    added_doc: &Value,
) -> Result<Value> {
    let doc = method(interp, doc, "rsplit", &[s("\n"), Value::int(1)])?;
    let doc = getitem(interp, &doc, &Value::int(0))?;
    let added = method(interp, added_doc, "split", &[s("\n"), Value::int(1)])?;
    let added = getitem(interp, &added, &Value::int(1))?;
    let doc = binop(interp, &doc, BinaryOp::Add, &s("\n"))?;
    binop(interp, &doc, BinaryOp::Add, &added)
}

/// `bool(obj.__doc__) and obj.__doc__.startswith('+')`; the docstring is
/// returned when it starts with `+`.
fn plus_doc(interp: &mut Interpreter, obj: &Value) -> Result<Option<Value>> {
    let doc = interp.get_attr(obj, "__doc__")?;
    if !truthy(interp, &doc)? {
        return Ok(None);
    }
    let starts = method(interp, &doc, "startswith", &[s("+")])?;
    Ok(truthy(interp, &starts)?.then_some(doc))
}

/// `_extend_docstrings(cls)`.
pub(crate) fn extend_docstrings(interp: &mut Interpreter, cls: &Value) -> Result<Value> {
    if let Some(doc) = plus_doc(interp, cls)? {
        let bases = interp.get_attr(cls, "__bases__")?;
        let first = getitem(interp, &bases, &Value::int(0))?;
        let base_doc = interp.get_attr(&first, "__doc__")?;
        let new_doc = append_doc(interp, &base_doc, &doc)?;
        interp.assign_attr(cls.clone(), "__doc__", new_doc)?;
    }
    let dict = interp.get_attr(cls, "__dict__")?;
    let items = method(interp, &dict, "items", &[])?;
    let pairs = interp.collect_iterable(&items)?;
    for pair in pairs {
        let mut two = unpack(interp, &pair, 2)?.into_iter();
        let name = two.next().unwrap_or_else(Value::none);
        let attr = two.next().unwrap_or_else(Value::none);
        let Some(added) = plus_doc(interp, &attr)? else {
            continue;
        };
        let name_text = text_of(&name).map(|t| t.into_owned()).unwrap_or_default();
        let bases = interp.get_attr(cls, "__bases__")?;
        for base in interp.collect_iterable(&bases)? {
            let mro = method(interp, &base, "mro", &[])?;
            let mut found = false;
            for c in interp.collect_iterable(&mro)? {
                let member = interp.get_attr(&c, &name_text)?;
                let doc = interp.get_attr(&member, "__doc__")?;
                if truthy(interp, &doc)? {
                    let new_doc = append_doc(interp, &doc, &added)?;
                    interp.assign_attr(attr.clone(), "__doc__", new_doc)?;
                    found = true;
                    break;
                }
            }
            if found {
                break;
            }
        }
    }
    Ok(cls.clone())
}
