//! `typing.Protocol` bookkeeping (`Protocol.__init_subclass__`'s
//! `_is_protocol`, `_ProtocolMeta.__init__`'s `__protocol_attrs__`),
//! `runtime_checkable`, and the module's own protocol and `IO` classes
//! (`SupportsInt` ... `SupportsRound`, `IO`, `BinaryIO`, `TextIO`).

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, PyKey, PySet, Value, ValueKind};

use super::args::{self, bind};
use super::generation;
use super::support::{
    ClassRc, call, call_builtin, getattr_opt, global, new_dict, repr_of, try_except, type_error,
};

/// CPython's `EXCLUDED_ATTRIBUTES` (`_TYPING_INTERNALS | _SPECIAL_NAMES |
/// {'_MutableMapping__marker'}`), plus the PyRust class-dictionary entries
/// CPython keeps outside `__dict__` (`__qualname__`).
const EXCLUDED_ATTRIBUTES: &[&str] = &[
    "__parameters__",
    "__orig_bases__",
    "__orig_class__",
    "_is_protocol",
    "_is_runtime_protocol",
    "__protocol_attrs__",
    "__non_callable_proto_members__",
    "__type_params__",
    "__abstractmethods__",
    "__annotations__",
    "__dict__",
    "__doc__",
    "__init__",
    "__module__",
    "__new__",
    "__slots__",
    "__subclasshook__",
    "__weakref__",
    "__class_getitem__",
    "_MutableMapping__marker",
    "__qualname__",
];

fn excluded(name: &str) -> bool {
    name.starts_with("_abc_") || EXCLUDED_ATTRIBUTES.contains(&name)
}

/// `_get_protocol_attrs(cls)`: the members declared in the class
/// dictionaries and annotations along the MRO, without `Protocol`,
/// `Generic` and `object`.
fn get_protocol_attrs(class: &ClassRc) -> PySet {
    let mut attrs = PySet::default();
    let mro = crate::interpreter::c3_linearize_classes(class);
    for base in mro.iter().take(mro.len().saturating_sub(1)) {
        let borrow = base.borrow();
        if borrow.name == "Protocol" || borrow.name == "Generic" {
            continue;
        }
        let mut names: Vec<String> = borrow.attrs.keys().cloned().collect();
        if let Some(annotations) = borrow.attrs.get("__annotations__")
            && let Some(dict) = annotations.as_dict()
        {
            for key in dict.keys() {
                if let PyKey::Str(name) = key
                    && let Some(name) = name.as_str()
                {
                    names.push(name.to_string());
                }
            }
        }
        for name in names {
            if !excluded(&name) {
                attrs.insert(PyKey::str_from(&name));
            }
        }
    }
    attrs
}

/// `Protocol.__init_subclass__` + `_ProtocolMeta.__init__` for a new
/// subclass of `typing.Protocol`.
pub(super) fn init_protocol_subclass(class: &ClassRc) {
    let has_own_flag = class.borrow().attrs.contains_key("_is_protocol");
    if !has_own_flag {
        let is_protocol = {
            let borrow = class.borrow();
            borrow
                .base
                .iter()
                .chain(borrow.extra_bases.iter())
                .any(generation::is_protocol_marker_class)
        };
        class
            .borrow_mut()
            .attrs
            .insert("_is_protocol".to_string(), Value::bool_(is_protocol));
    }
    let is_protocol = crate::interpreter::lookup_class_attr(class, "_is_protocol")
        .is_some_and(|flag| flag.truthy_raw());
    // Prohibit instantiation for protocol classes.
    let protocol_init =
        crate::interpreter::lookup_class_attr(&generation::current_protocol_class(), "__init__");
    if is_protocol && crate::interpreter::lookup_class_attr(class, "__init__") == protocol_init {
        class
            .borrow_mut()
            .attrs
            .insert("__init__".to_string(), Value::builtin_function(NO_INIT));
    }
    if is_protocol {
        let attrs = get_protocol_attrs(class);
        class
            .borrow_mut()
            .attrs
            .insert("__protocol_attrs__".to_string(), Value::set(attrs));
    }
    class.borrow_mut().bump_mutation_version();
}

/// Registry name of `_no_init_or_replace_init`.
const NO_INIT: &str = "typing._no_init_or_replace_init";

fn is_no_init(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction(name) if name == NO_INIT)
}

/// `_no_init_or_replace_init(self, *args, **kwargs)`: the `__init__` of a
/// protocol class, replaced by the first real `__init__` along the MRO the
/// first time a concrete subclass is instantiated.
pub(super) fn no_init_or_replace_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let cls = super::support::type_of(&this);
    let is_protocol = match getattr_opt(interp, &cls, "_is_protocol")? {
        Some(flag) => interp.truthy_value(&flag)?,
        None => false,
    };
    if is_protocol {
        return Err(type_error("Protocols cannot be instantiated"));
    }
    let ValueKind::PyClass(class) = cls.kind() else {
        return Ok(Value::none());
    };
    let class = Rc::clone(class);
    // Already using a custom `__init__`.
    if !crate::interpreter::lookup_class_attr(&class, "__init__")
        .is_some_and(|init| is_no_init(&init))
    {
        return Ok(Value::none());
    }
    let replacement = crate::interpreter::c3_linearize_classes(&class)
        .into_iter()
        .find_map(|base| {
            base.borrow()
                .attrs
                .get("__init__")
                .filter(|init| !is_no_init(init))
                .cloned()
        })
        .unwrap_or_else(|| Value::builtin_function("object.__init__"));
    interp.assign_attr(cls.clone(), "__init__", replacement)?;
    let init = interp.get_attr(&this, "__init__")?;
    interp.call_function_expanded(init, &args[1..])
}

/// `runtime_checkable(cls)`.
pub(super) fn runtime_checkable(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::RUNTIME_CHECKABLE, args)?;
    let cls = bound.or_none(0);
    runtime_checkable_value(interp, cls)
}

pub(super) fn runtime_checkable_value(interp: &mut Interpreter, cls: Value) -> Result<Value> {
    let generic = Value::py_class(generation::stable_generic_class());
    let is_generic = super::support::issubclass(interp, &cls, &generic)?;
    let is_protocol = match getattr_opt(interp, &cls, "_is_protocol")? {
        Some(flag) => interp.truthy_value(&flag)?,
        None => false,
    };
    if !is_generic || !is_protocol {
        let rendered = repr_of(interp, &cls)?;
        return Err(type_error(format!(
            "@runtime_checkable can be only applied to protocol classes, got {rendered}"
        )));
    }
    interp.assign_attr(cls.clone(), "_is_runtime_protocol", Value::bool_(true))?;
    // PEP 544 prohibits using issubclass() with protocols that have
    // non-method members.
    let members = interp.get_attr(&cls, "__protocol_attrs__")?;
    let mut non_callable = PySet::default();
    for attr in interp.collect_iterable(&members)? {
        let name = attr.as_str().map(str::to_owned).unwrap_or_default();
        let value = getattr_opt(interp, &cls, &name)?.unwrap_or_else(Value::none);
        let is_callable = try_except(interp, "Exception", |interp| {
            super::support::callable(interp, &value)
        })?;
        match is_callable {
            Ok(true) => {}
            Ok(false) => {
                non_callable.insert(PyKey::str_from(&name));
            }
            Err(_) => {
                let rendered = repr_of(interp, &attr)?;
                return Err(type_error(format!(
                    "Failed to determine whether protocol member {rendered} is a method member"
                )));
            }
        }
    }
    interp.assign_attr(
        cls.clone(),
        "__non_callable_proto_members__",
        Value::set(non_callable),
    )?;
    Ok(cls)
}

// ── The module's own protocol and IO classes ─────────────────────────────────

/// One `@abstractmethod` of a class body: its name, whether it is wrapped in
/// a `property`, and its annotations.
struct AbstractMember {
    name: &'static str,
    property: bool,
    annotations: Vec<(&'static str, Value)>,
}

fn method(name: &'static str, annotations: Vec<(&'static str, Value)>) -> AbstractMember {
    AbstractMember {
        name,
        property: false,
        annotations,
    }
}

fn prop(name: &'static str, ret: Value) -> AbstractMember {
    AbstractMember {
        name,
        property: true,
        annotations: vec![("return", ret)],
    }
}

/// A hidden `_AbstractMethod` standing in for an abstract `def ...: pass`.
fn abstract_method(class: &ClassRc, owner: &str, member: &AbstractMember) -> Result<Value> {
    let annotations = new_dict();
    for (name, value) in &member.annotations {
        annotations.dict_insert(PyKey::str_from(name), value.clone())?;
    }
    let mut attrs = InstanceAttrs::with_capacity(5);
    attrs.insert("__name__", Value::string(member.name));
    attrs.insert(
        "__qualname__",
        Value::string(format!("{owner}.{}", member.name)),
    );
    attrs.insert("__module__", Value::string("typing"));
    attrs.insert("__annotations__", annotations);
    attrs.insert("__doc__", Value::none());
    Ok(Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs,
    }))))
}

/// `class name(*bases): <doc>; __slots__ = (); <members>` built through
/// `types.resolve_bases` and `type(name, bases, ns)`.
fn build_class(
    interp: &mut Interpreter,
    abstract_class: &ClassRc,
    name: &'static str,
    bases: Vec<Value>,
    type_params: Option<Value>,
    members: Vec<AbstractMember>,
) -> Result<Value> {
    let types = interp.load_module("types")?;
    let resolve_bases = interp.get_attr(&types, "resolve_bases")?;
    let original = Value::tuple(bases);
    let resolved = call(interp, resolve_bases, std::slice::from_ref(&original))?;
    let ns = new_dict();
    ns.dict_insert(PyKey::str_from("__module__"), Value::string("typing"))?;
    ns.dict_insert(PyKey::str_from("__qualname__"), Value::string(name))?;
    if let Some(type_params) = type_params {
        ns.dict_insert(PyKey::str_from("__type_params__"), type_params)?;
    }
    ns.dict_insert(
        PyKey::str_from("__doc__"),
        super::docs::member(name).map_or_else(Value::none, Value::string),
    )?;
    ns.dict_insert(PyKey::str_from("__slots__"), Value::tuple(vec![]))?;
    for member in &members {
        let func = abstract_method(abstract_class, name, member)?;
        let value = if member.property {
            call_builtin(interp, "property", &[func])?
        } else {
            func
        };
        ns.dict_insert(PyKey::str_from(member.name), value)?;
    }
    if !resolved.is_identical_to(&original) {
        ns.dict_insert(PyKey::str_from("__orig_bases__"), original)?;
    }
    let type_class = Value::py_class(crate::interpreter::type_class_singleton());
    let class = call(interp, type_class, &[Value::string(name), resolved, ns])?;
    interp.assign_attr(class.clone(), "__module__", Value::string("typing"))?;
    Ok(class)
}

fn builtin_class(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// The implicit `Generic[T]` base of `class Name[T](Protocol)`.
fn pep695_generic_base(interp: &mut Interpreter, params: &Value) -> Result<Value> {
    call(
        interp,
        Value::builtin_function("builtins._pep695_generic_base"),
        std::slice::from_ref(params),
    )
}

/// Build `SupportsInt` ... `SupportsRound` and `IO`, `BinaryIO`, `TextIO`,
/// in CPython's order, returning `(name, class)` pairs.
pub(super) fn build_module_classes(
    interp: &mut Interpreter,
    abstract_class: &ClassRc,
) -> Result<Vec<(&'static str, Value)>> {
    let protocol = Value::py_class(generation::current_protocol_class());
    let int = builtin_class(interp, "int")?;
    let float = builtin_class(interp, "float")?;
    let complex = builtin_class(interp, "complex")?;
    let bytes = builtin_class(interp, "bytes")?;
    let bytearray = builtin_class(interp, "bytearray")?;
    let str_class = builtin_class(interp, "str")?;
    let bool_class = builtin_class(interp, "bool")?;
    let mut out: Vec<(&'static str, Value)> = Vec::new();

    for (name, dunder, ret) in [
        ("SupportsInt", "__int__", int.clone()),
        ("SupportsFloat", "__float__", float),
        ("SupportsComplex", "__complex__", complex),
        ("SupportsBytes", "__bytes__", bytes.clone()),
        ("SupportsIndex", "__index__", int.clone()),
    ] {
        let class = build_class(
            interp,
            abstract_class,
            name,
            vec![protocol.clone()],
            None,
            vec![method(dunder, vec![("return", ret)])],
        )?;
        out.push((name, runtime_checkable_value(interp, class)?));
    }

    for (name, dunder, with_ndigits) in [
        ("SupportsAbs", "__abs__", false),
        ("SupportsRound", "__round__", true),
    ] {
        let t = crate::interpreter::make_typevar_instance("T".to_string());
        let params = Value::tuple(vec![t.clone()]);
        let generic_t = pep695_generic_base(interp, &params)?;
        let mut annotations = Vec::new();
        if with_ndigits {
            annotations.push(("ndigits", int.clone()));
        }
        annotations.push(("return", t));
        let class = build_class(
            interp,
            abstract_class,
            name,
            vec![protocol.clone(), generic_t],
            Some(params),
            vec![method(dunder, annotations)],
        )?;
        out.push((name, runtime_checkable_value(interp, class)?));
    }

    let generic = Value::py_class(generation::stable_generic_class());
    let any_str = global("AnyStr")?;
    let list_alias = global("List")?;
    let list_any_str = interp.eval_index(&list_alias, any_str.clone())?;
    let io_generic = interp.eval_index(&generic, any_str.clone())?;
    let none = Value::none();
    let io = build_class(
        interp,
        abstract_class,
        "IO",
        vec![io_generic],
        None,
        vec![
            prop("mode", str_class.clone()),
            prop("name", str_class.clone()),
            method("close", vec![("return", none.clone())]),
            prop("closed", bool_class.clone()),
            method("fileno", vec![("return", int.clone())]),
            method("flush", vec![("return", none.clone())]),
            method("isatty", vec![("return", bool_class.clone())]),
            method(
                "read",
                vec![("n", int.clone()), ("return", any_str.clone())],
            ),
            method("readable", vec![("return", bool_class.clone())]),
            method(
                "readline",
                vec![("limit", int.clone()), ("return", any_str.clone())],
            ),
            method(
                "readlines",
                vec![("hint", int.clone()), ("return", list_any_str.clone())],
            ),
            method(
                "seek",
                vec![
                    ("offset", int.clone()),
                    ("whence", int.clone()),
                    ("return", int.clone()),
                ],
            ),
            method("seekable", vec![("return", bool_class.clone())]),
            method("tell", vec![("return", int.clone())]),
            method(
                "truncate",
                vec![("size", int.clone()), ("return", int.clone())],
            ),
            method("writable", vec![("return", bool_class.clone())]),
            method(
                "write",
                vec![("s", any_str.clone()), ("return", int.clone())],
            ),
            method(
                "writelines",
                vec![("lines", list_any_str), ("return", none.clone())],
            ),
            method("__enter__", vec![("return", Value::string("IO[AnyStr]"))]),
            method("__exit__", vec![("return", none.clone())]),
        ],
    )?;
    out.push(("IO", io.clone()));

    let io_bytes = interp.eval_index(&io, bytes.clone())?;
    let union = global("Union")?;
    let bytes_or_bytearray = interp.eval_index(&union, Value::tuple(vec![bytes, bytearray]))?;
    let binary_io = build_class(
        interp,
        abstract_class,
        "BinaryIO",
        vec![io_bytes],
        None,
        vec![
            method(
                "write",
                vec![("s", bytes_or_bytearray), ("return", int.clone())],
            ),
            method("__enter__", vec![("return", Value::string("BinaryIO"))]),
        ],
    )?;
    out.push(("BinaryIO", binary_io.clone()));

    let io_str = interp.eval_index(&io, str_class.clone())?;
    let optional = global("Optional")?;
    let optional_str = interp.eval_index(&optional, str_class.clone())?;
    let any = global("Any")?;
    let text_io = build_class(
        interp,
        abstract_class,
        "TextIO",
        vec![io_str],
        None,
        vec![
            prop("buffer", binary_io),
            prop("encoding", str_class),
            prop("errors", optional_str),
            prop("line_buffering", bool_class),
            prop("newlines", any),
            method("__enter__", vec![("return", Value::string("TextIO"))]),
        ],
    )?;
    out.push(("TextIO", text_io));
    Ok(out)
}

/// `_AbstractMethod.__repr__`: `<function IO.read at 0x...>`.
pub(super) fn abstract_method_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let qualname = super::support::own_attr(&this, "__qualname__").unwrap_or_else(Value::none);
    let qualname = super::support::str_of(interp, &qualname)?;
    let id = call_builtin(interp, "id", std::slice::from_ref(&this))?;
    let id = id.as_int().unwrap_or_default();
    Ok(Value::string(format!("<function {qualname} at {id:#x}>")))
}
