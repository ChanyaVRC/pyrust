//! `collections.namedtuple` and its `_tuplegetter` field descriptor.
//!
//! CPython 3.12 builds each named tuple with `type(typename, (tuple,), ns)`
//! from closures over the validated field names (`__new__` comes from an
//! `eval`'d lambda). Here the same class namespace is built natively: every
//! generated class gets its own function objects (the `_namedtuple.*`
//! dispatchers) and a [`Spec`] registered against the class, which the
//! dispatchers find again through the receiver's base chain, so subclasses
//! (`class TokenInfo(namedtuple(...))`) share their base's behaviour exactly as
//! they share its closures in CPython.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use indexmap::IndexMap;

use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, primitive_class_by_name,
    value_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyKey, Value, ValueKind};

use super::args::{Sig, bind, type_error};
use super::protocol::{builtin_type, call, call_method, class_of, iter, next, receiver, repr};

/// Registry names of the per-class method dispatchers.
pub(super) const NEW_FN: &str = "collections._namedtuple.__new__";
pub(super) const MAKE_FN: &str = "collections._namedtuple._make";
pub(super) const REPLACE_FN: &str = "collections._namedtuple._replace";
pub(super) const REPR_FN: &str = "collections._namedtuple.__repr__";
pub(super) const ASDICT_FN: &str = "collections._namedtuple._asdict";
pub(super) const GETNEWARGS_FN: &str = "collections._namedtuple.__getnewargs__";

/// `keyword.kwlist` (CPython 3.12).
const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// The closure state of one `namedtuple()` call.
pub(super) struct Spec {
    /// `_cls` followed by the field names: the `__new__` parameters.
    params: Vec<String>,
    /// This class's own `__new__` function object; its `__defaults__` are
    /// read at call time, as CPython's lambda reads its own.
    new_fn: Value,
    new_qualname: String,
    replace_qualname: String,
    repr_qualname: String,
    asdict_qualname: String,
    getnewargs_qualname: String,
    make_qualname: String,
}

impl Spec {
    fn num_fields(&self) -> usize {
        self.params.len() - 1
    }

    fn field(&self, i: usize) -> &str {
        &self.params[i + 1]
    }
}

/// State of one `_tuplegetter(index, doc)` descriptor.
pub(super) struct TupleGetter {
    pub(super) index: i64,
    pub(super) doc: Value,
}

pub(super) const TUPLEGETTER_TP: &str = "collections._tuplegetter";

type SpecEntry = (Weak<RefCell<PyClass>>, Rc<Spec>);

// Thread-local justification:
// (a) Why `thread_local!`: maps `!Send` weak `PyClass` identities of generated
//     named tuple classes to their closure state without exposing it in the
//     class `__dict__`, and remembers each `collections` generation's
//     `_tuplegetter` class for the factory.
// (b) Multi-interpreter / multi-threaded impact: entries are weak, keyed by the
//     class allocation and pruned on insertion, so interpreters on one thread
//     never see each other's classes; separate threads are fully isolated.
pyrust_core::gil_local! {
    static SPECS: RefCell<HashMap<usize, SpecEntry>> = RefCell::new(HashMap::new());
    static TUPLEGETTER_CLASSES: RefCell<Vec<Weak<RefCell<PyClass>>>> =
        const { RefCell::new(Vec::new()) };
}

fn register_spec(class: &Rc<RefCell<PyClass>>, spec: Spec) {
    SPECS.with(|specs| {
        let mut specs = specs.borrow_mut();
        specs.retain(|_, (weak, _)| weak.strong_count() > 0);
        specs.insert(
            Rc::as_ptr(class) as usize,
            (Rc::downgrade(class), Rc::new(spec)),
        );
    });
}

/// The spec of the named tuple class `class` derives from (searched along the
/// base chain, depth first in declaration order).
fn spec_for(class: &Rc<RefCell<PyClass>>) -> Option<Rc<Spec>> {
    SPECS.with(|specs| {
        let specs = specs.borrow();
        let lookup = |class: &Rc<RefCell<PyClass>>| {
            specs
                .get(&(Rc::as_ptr(class) as usize))
                .filter(|(weak, _)| weak.strong_count() > 0)
                .map(|(_, spec)| Rc::clone(spec))
        };
        if let Some(spec) = lookup(class) {
            return Some(spec);
        }
        let mut stack = vec![Rc::clone(class)];
        while let Some(current) = stack.pop() {
            if let Some(spec) = lookup(&current) {
                return Some(spec);
            }
            let borrowed = current.borrow();
            for extra in borrowed.extra_bases.iter().rev() {
                stack.push(Rc::clone(extra));
            }
            if let Some(base) = &borrowed.base {
                stack.push(Rc::clone(base));
            }
        }
        None
    })
}

/// Remember the `_tuplegetter` class of a freshly imported `collections`.
pub(super) fn register_tuplegetter_class(class: &Rc<RefCell<PyClass>>) {
    pyrust_builtins::tuple_getter::register_class(class);
    TUPLEGETTER_CLASSES.with(|classes| {
        let mut classes = classes.borrow_mut();
        classes.retain(|weak| weak.strong_count() > 0);
        classes.push(Rc::downgrade(class));
    });
}

fn tuplegetter_class() -> Result<Rc<RefCell<PyClass>>> {
    TUPLEGETTER_CLASSES
        .with(|classes| classes.borrow().iter().rev().find_map(Weak::upgrade))
        .ok_or_else(|| {
            PyError::runtime("internal: collections._tuplegetter is not initialized".to_string())
        })
}

/// A new `_tuplegetter` instance of `class`.
pub(super) fn make_tuplegetter(
    class: &Rc<RefCell<PyClass>>,
    index: i64,
    doc: Value,
) -> Result<Value> {
    let mut attrs = InstanceAttrs::new();
    // The interpreter's typed view of the descriptor (attribute caches).
    attrs.insert_slot(pyrust_builtins::tuple_getter::INDEX_SLOT, Value::int(index));
    let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs,
    })));
    crate::builtin_modules::macros::native_state::set_native_state(
        &instance,
        TupleGetter { index, doc },
    )?;
    Ok(instance)
}

fn tuple_class() -> Result<Rc<RefCell<PyClass>>> {
    primitive_class_by_name("tuple")
        .ok_or_else(|| PyError::runtime("internal: tuple class is not initialized".to_string()))
}

/// The items of a `tuple` or tuple-subclass instance.
pub(super) fn tuple_items(value: &Value) -> Option<Vec<Value>> {
    match value.kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        ValueKind::PyInstance(instance) => {
            let instance = instance.borrow();
            match instance.attrs.builtin_data().map(Value::kind) {
                Some(ValueKind::Tuple(items)) => Some(items.to_vec()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `tuple.__new__(cls, items)`.
fn tuple_new(cls: &Value, items: Vec<Value>) -> Result<Value> {
    let ValueKind::PyClass(class) = cls.kind() else {
        return Err(type_error(format!(
            "tuple.__new__(X): X is not a type object ({})",
            value_type_name_str(cls)
        )));
    };
    let tuple = tuple_class()?;
    if Rc::ptr_eq(class, &tuple) {
        return Ok(Value::tuple(items));
    }
    if !class_is_subclass_of(class, &tuple) {
        let name = class.borrow().name.clone();
        return Err(type_error(format!(
            "tuple.__new__({name}): {name} is not a subtype of tuple"
        )));
    }
    let mut attrs = InstanceAttrs::new();
    attrs.set_builtin_data(Value::tuple(items));
    Ok(Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs,
    }))))
}

fn str_repr(text: &str) -> String {
    Value::string(text).repr_raw()
}

fn value_error(message: String) -> PyError {
    PyError::named("ValueError", message)
}

/// `str(value)` as an exact `str`, or `None` when the result is not one.
fn to_exact_str(interp: &mut Interpreter, value: &Value) -> Result<Option<String>> {
    if let Some(text) = value.as_str() {
        return Ok(Some(text.to_string()));
    }
    let converted = call(interp, builtin_type("str"), std::slice::from_ref(value))?;
    Ok(converted.as_str().map(str::to_string))
}

fn is_identifier(interp: &mut Interpreter, name: &str) -> Result<bool> {
    let result = call_method(interp, &Value::string(name), "isidentifier", &[])?;
    interp.truthy_value(&result)
}

const NAMEDTUPLE_SIG: Sig<'static> = Sig {
    qualname: "namedtuple",
    params: &["typename", "field_names"],
    posonly: 0,
    defaults: 0,
    var_pos: false,
    kwonly: &["rename", "defaults", "module"],
    var_kw: false,
};

/// A fresh per-class function object for the dispatcher `name`, presented
/// under `qualname`.
fn method_function(name: &'static str, short: &str, qualname: &str, doc: Option<String>) -> Value {
    let function = Value::fresh_builtin_function(name);
    if let Some(rc) = function.as_function_rc() {
        rc.set_user_name(short.to_string());
        rc.set_user_qualname(qualname.to_string());
        if let Some(doc) = doc {
            *rc.doc.borrow_mut() = Value::string(doc);
        }
    }
    function
}

/// The attribute dict of the native function `function` (created on demand),
/// where the generated `__new__` keeps the function attributes CPython's
/// `eval`'d lambda has (`__annotations__`, `__kwdefaults__`, `__module__`).
fn function_attr_dict(function: &Value) -> Option<Value> {
    let rc = function.as_function_rc()?;
    let cell = rc
        .attrs
        .borrow_mut()
        .get_or_insert_with(|| Rc::new(RefCell::new(Value::dict(PyDict::default()))))
        .clone();
    let dict = cell.borrow().clone();
    Some(dict)
}

/// What `inspect.signature` needs of a generated `__new__`: the parameter
/// names (`_cls` first), its `__defaults__` and its `__annotations__`.
pub(crate) struct GeneratedNew {
    pub(crate) params: Vec<String>,
    pub(crate) defaults: Vec<Value>,
    pub(crate) annotations: Value,
}

/// The [`GeneratedNew`] description of `function` when it is the `__new__` a
/// `namedtuple()` call generated, else `None`.
pub(crate) fn generated_new(function: &Value) -> Option<GeneratedNew> {
    let rc = function.as_function_rc()?;
    let spec = SPECS.with(|specs| {
        specs
            .borrow()
            .values()
            .filter(|(weak, _)| weak.strong_count() > 0)
            .find(|(_, spec)| {
                spec.new_fn
                    .as_function_rc()
                    .is_some_and(|candidate| Rc::ptr_eq(candidate, rc))
            })
            .map(|(_, spec)| Rc::clone(spec))
    })?;
    let defaults = rc.defaults_value();
    let annotations = function_attr_dict(function)
        .and_then(|dict| {
            dict.as_dict()
                .and_then(|d| d.get(&PyKey::str_from("__annotations__")).cloned())
        })
        .unwrap_or_else(|| Value::dict(PyDict::default()));
    Some(GeneratedNew {
        params: spec.params.clone(),
        defaults: defaults
            .as_tuple()
            .map(<[Value]>::to_vec)
            .unwrap_or_default(),
        annotations,
    })
}

/// `new.__annotations__ = annotations` for a generated `__new__` (which
/// `typing.NamedTuple` does); `false` when `function` is not one.
pub(crate) fn set_generated_new_annotations(function: &Value, annotations: Value) -> bool {
    if generated_new(function).is_none() {
        return false;
    }
    let Some(dict) = function_attr_dict(function) else {
        return false;
    };
    dict.dict_insert(PyKey::str_from("__annotations__"), annotations)
        .is_ok()
}

/// The module name of the Python frame calling `namedtuple()`
/// (`sys._getframemodulename(1) or '__main__'`).
fn caller_module_name(interp: &mut Interpreter) -> Result<Value> {
    let frame = interp.build_frame_object(0, pyrust_core::get_current_vm_line() as i64);
    if frame.is_none() {
        return Ok(Value::string("__main__"));
    }
    let globals = interp.get_attr(&frame, "f_globals")?;
    if let Some(dict) = globals.as_dict()
        && let Some(name) = dict.get(&PyKey::str_from("__name__"))
        && name.as_str().is_some_and(|name| !name.is_empty())
    {
        return Ok(name.clone());
    }
    Ok(Value::string("__main__"))
}

/// `namedtuple(typename, field_names, *, rename=False, defaults=None, module=None)`.
pub(super) fn namedtuple(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&NAMEDTUPLE_SIG, args)?;
    let typename_arg = bound.req(0);
    let mut field_names_arg = bound.req(1);
    let rename = match bound.take(2) {
        Some(flag) => interp.truthy_value(&flag)?,
        None => false,
    };
    let defaults_arg = bound.or_none(3);
    let module_arg = bound.or_none(4);

    // if isinstance(field_names, str):
    //     field_names = field_names.replace(',', ' ').split()
    if let Some(text) = field_names_arg.as_str() {
        let replaced = Value::string(text.replace(',', " "));
        field_names_arg = call_method(interp, &replaced, "split", &[])?;
    } else if super::protocol::is_builtin_instance(&field_names_arg, "str") {
        let replaced = call_method(
            interp,
            &field_names_arg,
            "replace",
            &[Value::string(","), Value::string(" ")],
        )?;
        field_names_arg = call_method(interp, &replaced, "split", &[])?;
    }
    // field_names = list(map(str, field_names))
    let mut field_names: Vec<Option<String>> = Vec::new();
    let iterator = iter(interp, &field_names_arg)?;
    while let Some(item) = next(interp, &iterator)? {
        field_names.push(to_exact_str(interp, &item)?);
    }
    let typename = to_exact_str(interp, &typename_arg)?;

    if rename {
        let mut seen: Vec<String> = Vec::new();
        for (index, slot) in field_names.iter_mut().enumerate() {
            let Some(name) = slot.clone() else {
                continue;
            };
            let invalid = !is_identifier(interp, &name)?
                || KEYWORDS.contains(&name.as_str())
                || name.starts_with('_')
                || seen.contains(&name);
            if invalid {
                *slot = Some(format!("_{index}"));
            }
            seen.push(name);
        }
    }

    for name in std::iter::once(&typename).chain(field_names.iter()) {
        let Some(name) = name else {
            return Err(type_error("Type names and field names must be strings"));
        };
        if !is_identifier(interp, name)? {
            return Err(value_error(format!(
                "Type names and field names must be valid identifiers: {}",
                str_repr(name)
            )));
        }
        if KEYWORDS.contains(&name.as_str()) {
            return Err(value_error(format!(
                "Type names and field names cannot be a keyword: {}",
                str_repr(name)
            )));
        }
    }
    let typename = typename.unwrap_or_default();
    let fields: Vec<String> = field_names.into_iter().flatten().collect();

    let mut seen: Vec<&str> = Vec::new();
    for name in &fields {
        if name.starts_with('_') && !rename {
            return Err(value_error(format!(
                "Field names cannot start with an underscore: {}",
                str_repr(name)
            )));
        }
        if seen.contains(&name.as_str()) {
            return Err(value_error(format!(
                "Encountered duplicate field name: {}",
                str_repr(name)
            )));
        }
        seen.push(name);
    }

    let mut field_defaults = PyDict::default();
    let defaults = if defaults_arg.is_none() {
        None
    } else {
        let defaults = interp.collect_iterable(&defaults_arg)?;
        if defaults.len() > fields.len() {
            return Err(type_error("Got more default values than field names"));
        }
        let first = fields.len() - defaults.len();
        for (name, value) in fields[first..].iter().zip(defaults.iter()) {
            field_defaults.insert(PyKey::str_from(name), value.clone());
        }
        Some(defaults)
    };

    let num_fields = fields.len();
    let mut arg_list = fields.join(", ");
    if num_fields == 1 {
        arg_list.push(',');
    }
    let fields_value = Value::tuple(fields.iter().map(Value::string).collect());

    let new_qualname = format!("{typename}.__new__");
    let new_fn = method_function(
        NEW_FN,
        "__new__",
        &new_qualname,
        Some(format!("Create new instance of {typename}({arg_list})")),
    );
    if let Some(function) = new_fn.as_function_rc() {
        // `__defaults__` is `None` without `defaults=` and a tuple (possibly
        // empty) with it.
        function.set_defaults_override(match &defaults {
            Some(defaults) => Value::tuple(defaults.clone()),
            None => Value::none(),
        });
    }
    // The attributes of CPython's `eval`'d `__new__` lambda: its annotations
    // (`typing.NamedTuple` fills them in), no keyword-only defaults and the
    // `namedtuple_<typename>` module of the scratch namespace it runs in.
    if let Some(attrs) = function_attr_dict(&new_fn) {
        attrs.dict_insert(
            PyKey::str_from("__annotations__"),
            Value::dict(PyDict::default()),
        )?;
        attrs.dict_insert(PyKey::str_from("__kwdefaults__"), Value::none())?;
        attrs.dict_insert(
            PyKey::str_from("__module__"),
            Value::string(format!("namedtuple_{typename}")),
        )?;
    }
    let make_qualname = format!("{typename}._make");
    let make_fn = method_function(
        MAKE_FN,
        "_make",
        &make_qualname,
        Some(format!(
            "Make a new {typename} object from a sequence or iterable"
        )),
    );
    let replace_qualname = format!("{typename}._replace");
    let replace_fn = method_function(
        REPLACE_FN,
        "_replace",
        &replace_qualname,
        Some(format!(
            "Return a new {typename} object replacing specified fields with new values"
        )),
    );
    let repr_qualname = format!("{typename}.__repr__");
    let repr_fn = method_function(
        REPR_FN,
        "__repr__",
        &repr_qualname,
        Some("Return a nicely formatted representation string".to_string()),
    );
    let asdict_qualname = format!("{typename}._asdict");
    let asdict_fn = method_function(
        ASDICT_FN,
        "_asdict",
        &asdict_qualname,
        Some("Return a new dict which maps field names to their values.".to_string()),
    );
    let getnewargs_qualname = format!("{typename}.__getnewargs__");
    let getnewargs_fn = method_function(
        GETNEWARGS_FN,
        "__getnewargs__",
        &getnewargs_qualname,
        Some("Return self as a plain tuple.  Used by copy and pickle.".to_string()),
    );

    let mut namespace: IndexMap<String, Value> = IndexMap::new();
    namespace.insert(
        "__doc__".to_string(),
        Value::string(format!("{typename}({arg_list})")),
    );
    namespace.insert("__slots__".to_string(), Value::tuple(Vec::new()));
    namespace.insert("_fields".to_string(), fields_value.clone());
    namespace.insert("_field_defaults".to_string(), Value::dict(field_defaults));
    namespace.insert("__new__".to_string(), new_fn.clone());
    namespace.insert(
        "_make".to_string(),
        pyrust_builtins::classmethod::class_method_any(make_fn),
    );
    namespace.insert("_replace".to_string(), replace_fn);
    namespace.insert("__repr__".to_string(), repr_fn);
    namespace.insert("_asdict".to_string(), asdict_fn);
    namespace.insert("__getnewargs__".to_string(), getnewargs_fn);
    namespace.insert("__match_args__".to_string(), fields_value.clone());
    let getter_class = tuplegetter_class()?;
    for (index, name) in fields.iter().enumerate() {
        let doc = Value::string(format!("Alias for field number {index}"));
        namespace.insert(
            name.clone(),
            make_tuplegetter(&getter_class, index as i64, doc)?,
        );
    }
    let module = if module_arg.is_none() {
        caller_module_name(interp)?
    } else {
        module_arg
    };
    namespace.insert("__module__".to_string(), module);

    let mut params = Vec::with_capacity(num_fields + 1);
    params.push("_cls".to_string());
    params.extend(fields);
    let result = interp.build_class_via_type(
        typename,
        Some(tuple_class()?),
        Vec::new(),
        namespace,
        None,
        &[],
    )?;
    let ValueKind::PyClass(class) = result.kind() else {
        return Err(PyError::runtime(
            "internal: namedtuple() built a non-class".to_string(),
        ));
    };
    register_spec(
        class,
        Spec {
            params,
            new_fn,
            new_qualname,
            replace_qualname,
            repr_qualname,
            asdict_qualname,
            getnewargs_qualname,
            make_qualname,
        },
    );
    Ok(result)
}

fn internal_receiver(fn_name: &str) -> PyError {
    type_error(format!(
        "{fn_name}() requires a class created by collections.namedtuple()"
    ))
}

/// The spec of the named tuple class `cls` (a class value).
fn class_spec(cls: &Value, fn_name: &str) -> Result<Rc<Spec>> {
    match cls.kind() {
        ValueKind::PyClass(class) => spec_for(class).ok_or_else(|| internal_receiver(fn_name)),
        _ => Err(internal_receiver(fn_name)),
    }
}

/// The spec of the named tuple instance `this`.
fn instance_spec(this: &Value, fn_name: &str) -> Result<Rc<Spec>> {
    match this.kind() {
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            spec_for(&class).ok_or_else(|| internal_receiver(fn_name))
        }
        _ => Err(internal_receiver(fn_name)),
    }
}

/// `__new__(_cls, field0, field1, ...)`.
pub(super) fn tuple_new_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = interp;
    let cls = receiver(args, "__new__")?;
    let spec = class_spec(cls, "__new__")?;
    let n = spec.params.len();
    // Fast path: every field passed positionally.
    if args.len() == n && args.iter().all(|arg| arg.name.is_none()) {
        let items = args[1..].iter().map(|arg| arg.value.clone()).collect();
        return tuple_new(cls, items);
    }
    let defaults = match spec.new_fn.as_function_rc().map(|f| f.defaults_value()) {
        Some(value) => value.as_tuple().map(<[Value]>::to_vec).unwrap_or_default(),
        None => Vec::new(),
    };
    let ndefaults = defaults.len().min(n);
    let sig = Sig {
        qualname: &spec.new_qualname,
        params: &spec.params,
        posonly: 0,
        defaults: ndefaults,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    };
    let mut bound = bind(&sig, args)?;
    let first_default = n - ndefaults;
    let skip = defaults.len() - ndefaults;
    let mut items = Vec::with_capacity(n - 1);
    for i in 1..n {
        let value = match bound.take(i) {
            Some(value) => value,
            None => defaults[skip + i - first_default].clone(),
        };
        items.push(value);
    }
    tuple_new(cls, items)
}

/// `_make(cls, iterable)` (bound by its `classmethod`).
pub(super) fn make_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let cls = receiver(args, "_make")?;
    let spec = class_spec(cls, "_make")?;
    let sig = Sig::plain(&spec.make_qualname, &["cls", "iterable"]);
    let mut bound = bind(&sig, args)?;
    let iterable = bound.req(1);
    let items = interp.collect_iterable(&iterable)?;
    let got = items.len();
    let result = tuple_new(cls, items)?;
    if got != spec.num_fields() {
        return Err(type_error(format!(
            "Expected {} arguments, got {got}",
            spec.num_fields()
        )));
    }
    Ok(result)
}

/// `_replace(self, /, **kwds)`.
pub(super) fn replace_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "_replace")?.clone();
    let spec = instance_spec(&this, "_replace")?;
    let sig = Sig {
        qualname: &spec.replace_qualname,
        params: &["self"],
        posonly: 1,
        defaults: 0,
        var_pos: false,
        kwonly: &[],
        var_kw: true,
    };
    let bound = bind(&sig, args)?;
    let mut kwds = bound.var_kw;
    // self._make(map(kwds.pop, field_names, self)): `map` iterates `self`
    // (a subclass may override `__iter__`) and stops at the shorter input.
    let mut values = Vec::with_capacity(spec.num_fields());
    let iterator = iter(interp, &this)?;
    for i in 0..spec.num_fields() {
        let Some(value) = next(interp, &iterator)? else {
            break;
        };
        let name = spec.field(i);
        match kwds.iter().position(|(key, _)| key == name) {
            Some(found) => values.push(kwds.remove(found).1),
            None => values.push(value),
        }
    }
    let make = interp.get_attr(&this, "_make")?;
    let result = call(interp, make, &[Value::list(values)])?;
    if !kwds.is_empty() {
        let names: Vec<Value> = kwds
            .into_iter()
            .map(|(name, _)| Value::string(name))
            .collect();
        return Err(value_error(format!(
            "Got unexpected field names: {}",
            repr(interp, &Value::list(names))?
        )));
    }
    Ok(result)
}

/// `__repr__(self)`: `self.__class__.__name__ + repr_fmt % self`.
pub(super) fn repr_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__repr__")?.clone();
    let spec = instance_spec(&this, "__repr__")?;
    bind(&Sig::plain(&spec.repr_qualname, &["self"]), args)?;
    let class = class_of(interp, &this)?;
    let name = interp.get_attr(&class, "__name__")?;
    let Some(name) = name.as_str().map(str::to_string) else {
        return Err(type_error(format!(
            "can only concatenate str (not \"{}\") to str",
            value_type_name_str(&name)
        )));
    };
    let items = tuple_items(&this).unwrap_or_default();
    let num_fields = spec.num_fields();
    if items.len() < num_fields {
        return Err(type_error("not enough arguments for format string"));
    }
    if items.len() > num_fields {
        return Err(type_error(
            "not all arguments converted during string formatting",
        ));
    }
    let mut out = name;
    out.push('(');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(spec.field(i));
        out.push('=');
        out.push_str(&repr(interp, item)?);
    }
    out.push(')');
    Ok(Value::string(out))
}

/// `_asdict(self)`: `dict(zip(self._fields, self))`.
pub(super) fn asdict_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "_asdict")?.clone();
    let spec = instance_spec(&this, "_asdict")?;
    bind(&Sig::plain(&spec.asdict_qualname, &["self"]), args)?;
    let fields = interp.get_attr(&this, "_fields")?;
    let fields_iter = iter(interp, &fields)?;
    let values_iter = iter(interp, &this)?;
    let result = Value::dict(PyDict::default());
    loop {
        let Some(field) = next(interp, &fields_iter)? else {
            break;
        };
        let Some(value) = next(interp, &values_iter)? else {
            break;
        };
        interp.dict_set_value(&result, field, value)?;
    }
    Ok(result)
}

/// `__getnewargs__(self)`: `tuple(self)`.
pub(super) fn getnewargs_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args, "__getnewargs__")?.clone();
    let spec = instance_spec(&this, "__getnewargs__")?;
    bind(&Sig::plain(&spec.getnewargs_qualname, &["self"]), args)?;
    // `tuple(self)` iterates a subclass through its `__iter__`
    // (`platform.uname_result` appends `processor`).
    call(interp, builtin_type("tuple"), &[this])
}

// ── _tuplegetter ─────────────────────────────────────────────────────────────

/// `_tuplegetter(index, doc, /)`.
pub(super) fn tuplegetter_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let cls = receiver(args, "_tuplegetter")?;
    let ValueKind::PyClass(class) = cls.kind() else {
        return Err(type_error(
            "_tuplegetter.__new__(X): X is not a type object",
        ));
    };
    let rest = &args[1..];
    if rest.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error("_tuplegetter() takes no keyword arguments"));
    }
    if rest.len() != 2 {
        return Err(type_error(format!(
            "_tuplegetter expected 2 arguments, got {}",
            rest.len()
        )));
    }
    let index_value = &rest[0].value;
    let index = match index_value.as_int() {
        Some(index) => index,
        None => {
            let index = <crate::interpreter::builtin_args::PyIndex as crate::interpreter::builtin_args::FromValue>::try_from_value_with_interp(
                interp,
                index_value,
                "_tuplegetter",
                "index",
            )?;
            index.expect_i64("_tuplegetter", "index")?
        }
    };
    make_tuplegetter(class, index, rest[1].value.clone())
}

fn tuplegetter_state<R>(this: &Value, f: impl FnOnce(&TupleGetter) -> R) -> Result<R> {
    crate::builtin_modules::macros::native_state::with_native_state::<TupleGetter, _>(
        this,
        TUPLEGETTER_TP,
        |state| Ok(f(state)),
    )
}

/// `_tuplegetter.__get__(self, instance, owner=None)`.
pub(super) fn tuplegetter_get(args: &[ExpandedCallArg]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 || args.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error(format!(
            "expected 1 or 2 arguments, got {}",
            args.len().saturating_sub(1)
        )));
    }
    let this = &args[0].value;
    let obj = &args[1].value;
    let index = tuplegetter_state(this, |state| state.index)?;
    if obj.is_none() {
        return Ok(this.clone());
    }
    let item = match obj.kind() {
        ValueKind::Tuple(items) => Some(
            usize::try_from(index)
                .ok()
                .and_then(|i| items.get(i).cloned()),
        ),
        ValueKind::PyInstance(instance) => {
            let instance = instance.borrow();
            match instance.attrs.builtin_data().map(Value::kind) {
                Some(ValueKind::Tuple(items)) => Some(
                    usize::try_from(index)
                        .ok()
                        .and_then(|i| items.get(i).cloned()),
                ),
                _ => None,
            }
        }
        _ => None,
    };
    match item {
        Some(Some(value)) => Ok(value),
        Some(None) => Err(PyError::named("IndexError", "tuple index out of range")),
        None => Err(type_error(format!(
            "descriptor for index '{index}' for tuple subclasses doesn't apply to '{}' object",
            value_type_name_str(obj)
        ))),
    }
}

/// `_tuplegetter.__set__` / `__delete__`.
pub(super) fn tuplegetter_set(deleting: bool) -> Result<Value> {
    Err(PyError::named(
        "AttributeError",
        if deleting {
            "can't delete attribute"
        } else {
            "can't set attribute"
        },
    ))
}

/// `_tuplegetter.__reduce__(self)`: `(type(self), (index, doc))`.
pub(super) fn tuplegetter_reduce(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args, "__reduce__")?.clone();
    let (index, doc) = tuplegetter_state(&this, |state| (state.index, state.doc.clone()))?;
    let class = class_of(interp, &this)?;
    Ok(Value::tuple(vec![
        class,
        Value::tuple(vec![Value::int(index), doc]),
    ]))
}

/// `_tuplegetter.__doc__` getter.
pub(super) fn tuplegetter_doc(this: &Value) -> Result<Value> {
    tuplegetter_state(this, |state| state.doc.clone())
}

/// `_tuplegetter.__doc__` setter.
pub(super) fn tuplegetter_set_doc(this: &Value, doc: Value) -> Result<Value> {
    crate::builtin_modules::macros::native_state::with_native_state_mut::<TupleGetter, _>(
        this,
        TUPLEGETTER_TP,
        |state| {
            state.doc = doc;
            Ok(Value::none())
        },
    )
}
