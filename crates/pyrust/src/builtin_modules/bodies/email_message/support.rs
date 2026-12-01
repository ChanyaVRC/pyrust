//! Interpreter plumbing of the native `email.message` port: the module
//! namespace the `def`s read their globals from, the classes `super()`
//! starts from, and the Python operations the methods share.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    DirectNativeMethod, ExpandedCallArg, Interpreter, ReadMethodCachePlan, WriteAttributeCachePlan,
    builtin_data_backing, instance_write_attribute_plan, is_custom_getattribute, lookup_class_attr,
    read_method_cache_plan,
};
use crate::value::{PyClass, PyModule, UserFunction, Value, ValueKind};

use crate::builtin_modules::bz2::support::method as generic_method;
pub(crate) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, truthy, try_except,
};
pub(crate) use crate::builtin_modules::email_parseaddr::support::{
    append, code_points, concat, join, length, lower, s, test, text_of, to_str, tuple, type_error,
    unpack,
};
pub(crate) use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_general};
pub(crate) use crate::builtin_modules::traceback::support::{GenBody, PyIter, drive, generator};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native methods of the most recently imported `email.message`
/// module share.
pub(super) struct Generation {
    /// The module namespace: the source's globals.
    pub(super) module: Rc<RefCell<PyModule>>,
    /// The `compat32` object `Message.__init__` captured as its default.
    pub(super) compat32: Value,
    /// The `MIMEPart` class (the `__class__` cell of its methods).
    pub(super) mimepart: Value,
    /// The `EmailMessage` class (the `__class__` cell of its methods).
    pub(super) email_message: Value,
    /// A private `object()` standing in for the source's `missing` sentinels.
    pub(super) missing: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `utils`, `errors`, `Charset`, `StringIO`, `BytesIO` and `tspecials`
//     through its module namespace at call time, `Message.__init__` keeps the
//     `compat32` default it was defined with, and `super()` in `MIMEPart` /
//     `EmailMessage` starts from the class the method was defined in.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module, its classes and the policy default
//     only, no user data.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<Generation>>> = const { RefCell::new(None) };
}

/// Remember the module generation whose globals the methods read.
pub(super) fn install(generation: Generation) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(generation)));
}

/// The current module generation.
pub(super) fn generation() -> Result<Rc<Generation>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("email.message: module is not initialised".into()))
}

/// A global of the `email.message` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let value = generation()?.module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `<global>.<name>`, e.g. `utils.quote`.
pub(super) fn global_attr(
    interp: &mut Interpreter,
    global_name: &str,
    name: &str,
) -> Result<Value> {
    let module = global(global_name)?;
    interp.get_attr(&module, name)
}

/// `<global>.<name>(*args)`, e.g. `utils.unquote(value)`.
pub(super) fn call_global_attr(
    interp: &mut Interpreter,
    global_name: &str,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let callee = global_attr(interp, global_name, name)?;
    call(interp, callee, args)
}

// ---------------------------------------------------------------------------
// Attributes and calls
// ---------------------------------------------------------------------------

/// `(class, name, is_write, class_version, class_epoch)`: as of that stamp,
/// reading (or writing) `name` on an instance of `class` is exactly a read
/// of (or an insert into) the instance `__dict__`.
type PlainEntry = (Weak<RefCell<PyClass>>, &'static str, bool, u64, u64);

/// Bounded so classes created in a loop cannot grow the table without limit.
const PLAIN_CAPACITY: usize = 64;

// Per-interpreter state (`gil_local!`):
// (a) Why: the methods read and write the message state (`self._headers`,
//     `self.policy`, `self._payload`, ...) on every call; the VM's
//     per-site attribute caches made the former Python body cheap, and a
//     generic native lookup linearizes the MRO (for `__setattr__` and data
//     descriptors) every time.  This remembers, per class identity, that an
//     access is plain.
// (b) Entries hold weak class references validated by the class mutation
//     version and the global class epoch, so a stale entry is a miss.  Each
//     interpreter (GIL context) has its own table; it holds no user data.
pyrust_core::gil_local! {
    static PLAIN: RefCell<Vec<PlainEntry>> = const { RefCell::new(Vec::new()) };
}

/// Whether reading (`write == false`) or writing `name` on instances of
/// `class` bypasses every class-level hook: no attribute `name` on the class
/// and no custom `__getattribute__` for a read; the default `__setattr__`
/// and no data descriptor for a write.
fn plain(class: &Rc<RefCell<PyClass>>, name: &'static str, write: bool) -> bool {
    let version = class.borrow().mutation_version.get();
    let cached = PLAIN.with(|entries| {
        entries
            .borrow()
            .iter()
            .any(|(weak, cached, is_write, v, e)| {
                weak.as_ptr() == Rc::as_ptr(class)
                    && *cached == name
                    && *is_write == write
                    && pyrust_core::class_cache_stamp_matches(version, *v, *e)
            })
    });
    if cached {
        return true;
    }
    let is_plain = if write {
        matches!(
            instance_write_attribute_plan(Rc::clone(class), name, false),
            WriteAttributeCachePlan::Instance(_)
        )
    } else {
        lookup_class_attr(class, name).is_none()
            && lookup_class_attr(class, "__getattribute__")
                .is_none_or(|value| !is_custom_getattribute(&value))
    };
    if is_plain && let Some((v, e)) = pyrust_core::class_cache_stamp(version) {
        PLAIN.with(|entries| {
            let mut entries = entries.borrow_mut();
            entries.retain(|(weak, cached, is_write, ..)| {
                weak.strong_count() > 0
                    && !(weak.as_ptr() == Rc::as_ptr(class)
                        && *cached == name
                        && *is_write == write)
            });
            if entries.len() >= PLAIN_CAPACITY {
                entries.remove(0);
            }
            entries.push((Rc::downgrade(class), name, write, v, e));
        });
    }
    is_plain
}

/// A method resolved through an instance's class, callable without binding.
#[derive(Clone)]
enum CachedMethod {
    /// A native method descriptor, called through its registry dispatch.
    Native(DirectNativeMethod),
    /// A plain Python function.
    User(Weak<UserFunction>),
}

/// `(class, name, class_version, class_epoch, method)`: as of that stamp,
/// `obj.name(...)` on an instance of `class` with no instance attribute
/// `name` calls `method` with `obj` prepended.
type MethodEntry = (Weak<RefCell<PyClass>>, &'static str, u64, u64, CachedMethod);

// Per-interpreter state (`gil_local!`):
// (a) Why: every `self.<method>(...)` / `self.policy.<method>(...)` of the
//     source is a method call the VM serves from a per-site `CallMethod`
//     cache; this keeps the same resolution (`read_method_cache_plan`,
//     `DirectNativeMethod`) per class instead of walking the MRO and
//     allocating a bound method on every call.
// (b) Entries hold weak class and function references validated by the
//     class mutation version and the global class epoch, so a stale entry is
//     a miss.  Each interpreter (GIL context) has its own table; it holds no
//     user data.
pyrust_core::gil_local! {
    static METHODS: RefCell<Vec<MethodEntry>> = const { RefCell::new(Vec::new()) };
}

/// The method `name` of instances of `class`, when the call can skip binding.
fn cached_method(
    obj: &Value,
    class: &Rc<RefCell<PyClass>>,
    name: &'static str,
) -> Option<CachedMethod> {
    let version = class.borrow().mutation_version.get();
    let cached = METHODS.with(|entries| {
        entries
            .borrow()
            .iter()
            .find(|(weak, cached, v, e, _)| {
                weak.as_ptr() == Rc::as_ptr(class)
                    && *cached == name
                    && pyrust_core::class_cache_stamp_matches(version, *v, *e)
            })
            .map(|entry| entry.4.clone())
    });
    if cached.is_some() {
        return cached;
    }
    let ReadMethodCachePlan::Class(value) = read_method_cache_plan(obj, name) else {
        return None;
    };
    let method = match value.kind() {
        ValueKind::UserFunction(function) => CachedMethod::User(Rc::downgrade(function)),
        ValueKind::BuiltinFunction(_) => CachedMethod::Native(DirectNativeMethod::resolve(&value)?),
        _ => return None,
    };
    let (v, e) = pyrust_core::class_cache_stamp(version)?;
    METHODS.with(|entries| {
        let mut entries = entries.borrow_mut();
        entries.retain(|(weak, cached, ..)| {
            weak.strong_count() > 0 && !(weak.as_ptr() == Rc::as_ptr(class) && *cached == name)
        });
        if entries.len() >= PLAIN_CAPACITY {
            entries.remove(0);
        }
        entries.push((Rc::downgrade(class), name, v, e, method.clone()));
    });
    Some(method)
}

/// `obj.name(*args)`.
pub(super) fn method(
    interp: &mut Interpreter,
    obj: &Value,
    name: &'static str,
    args: &[Value],
) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = obj.kind() {
        let (class, shadowed) = {
            let instance = instance.borrow();
            (
                Rc::clone(&instance.class),
                instance.attrs.get(name).is_some(),
            )
        };
        if !shadowed && let Some(cached) = cached_method(obj, &class, name) {
            match cached {
                CachedMethod::Native(handle) => {
                    return interp.call_direct_native_method(
                        handle,
                        obj.clone(),
                        args.iter().cloned().collect(),
                    );
                }
                CachedMethod::User(function) => {
                    if let Some(function) = function.upgrade() {
                        let expanded: Vec<ExpandedCallArg> = args
                            .iter()
                            .cloned()
                            .map(|value| ExpandedCallArg { name: None, value })
                            .collect();
                        return interp.call_user_function_expanded(
                            function,
                            &expanded,
                            std::slice::from_ref(obj),
                        );
                    }
                }
            }
        }
    }
    generic_method(interp, obj, name, args)
}

/// `obj.name`, read straight from the instance `__dict__` when nothing on
/// the class can intercept it.
pub(super) fn attr(interp: &mut Interpreter, obj: &Value, name: &'static str) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = obj.kind() {
        let (class, value) = {
            let instance = instance.borrow();
            (
                Rc::clone(&instance.class),
                instance.attrs.get(name).cloned(),
            )
        };
        if let Some(value) = value
            && plain(&class, name, false)
        {
            return Ok(value);
        }
    }
    interp.get_attr(obj, name)
}

/// `obj.name = value`, stored straight into the instance `__dict__` when
/// nothing on the class can intercept it.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    obj: &Value,
    name: &'static str,
    value: Value,
) -> Result<()> {
    if let ValueKind::PyInstance(instance) = obj.kind() {
        let class = Rc::clone(&instance.borrow().class);
        if plain(&class, name, true) {
            // The displaced value is dropped after the borrow ends.
            let old = instance.borrow_mut().attrs.insert(name, value);
            drop(old);
            return Ok(());
        }
    }
    interp.assign_attr(obj.clone(), name, value)
}

/// The `__class__` cell of the native method `<class_name>.<name>`: the class
/// `class` of the current module generation when `this` is an instance of
/// it, otherwise the class of `type(this).__mro__` whose own `__dict__`
/// holds that native method (an instance of a class from an earlier import
/// of the module).
fn defining_class(
    interp: &mut Interpreter,
    class: &Value,
    class_name: &str,
    this: &Value,
    name: &str,
) -> Result<Value> {
    let own = crate::interpreter::value_class(this);
    if let (ValueKind::PyClass(own_rc), ValueKind::PyClass(class_rc)) = (own.kind(), class.kind())
        && crate::interpreter::class_is_subclass_of(own_rc, class_rc)
    {
        return Ok(class.clone());
    }
    let key = format!("email.message.{class_name}.{name}");
    let mro = interp.get_attr(&own, "__mro__")?;
    for candidate in items_of(interp, &mro)? {
        let ValueKind::PyClass(rc) = candidate.kind() else {
            continue;
        };
        let defines = rc.borrow().attrs.get(name).is_some_and(
            |value| matches!(value.kind(), ValueKind::BuiltinFunction(found) if found == key),
        );
        if defines {
            return Ok(candidate.clone());
        }
    }
    // `super()` itself reports the mismatch.
    Ok(class.clone())
}

/// `super().<name>` in the native method `<class_name>.<name>`, `class`
/// being that class in the current module generation.
pub(super) fn super_attr(
    interp: &mut Interpreter,
    class: &Value,
    class_name: &str,
    this: &Value,
    name: &str,
) -> Result<Value> {
    let class = defining_class(interp, class, class_name, this, name)?;
    let super_type =
        crate::builtin_modules::email_parseaddr::support::module_attr(interp, "builtins", "super")?;
    let proxy = call(interp, super_type, &[class, this.clone()])?;
    interp.get_attr(&proxy, name)
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key.clone())
}

/// `obj[key] = value`.
pub(super) fn setitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: &Value,
    value: Value,
) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, obj.clone(), key.clone(), value)
}

/// `del obj[key]`.
pub(super) fn delitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<()> {
    crate::builtin_modules::operator::delitem_value(interp, obj.clone(), key.clone())
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let found = interp.eval_in(container.clone(), item.clone())?;
    truthy(interp, &found)
}

/// `a == b`, natively for two exact `str`.
pub(super) fn eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    test(interp, a, BinaryOp::Eq, b)
}

/// `isinstance(value, cls)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, cls: &Value) -> Result<bool> {
    let result = crate::builtin_modules::email_parseaddr::support::call_builtin(
        interp,
        "isinstance",
        &[value.clone(), cls.clone()],
    )?;
    truthy(interp, &result)
}

/// `isinstance(value, str)`.
pub(super) fn is_str(value: &Value) -> bool {
    text_of(value).is_some()
}

/// `isinstance(value, list)`.
pub(super) fn is_list(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::List(_))
        || builtin_data_backing(value).is_some_and(|backing| backing.is_list())
}

/// `isinstance(value, tuple)`.
pub(super) fn is_tuple(value: &Value) -> bool {
    value.as_tuple().is_some()
        || builtin_data_backing(value).is_some_and(|backing| backing.as_tuple().is_some())
}

/// `isinstance(value, bytes)`.
pub(super) fn bytes_of(value: &Value) -> Option<Rc<Vec<u8>>> {
    if let ValueKind::Bytes(data) = value.kind() {
        return Some(Rc::clone(data));
    }
    let backing = builtin_data_backing(value)?;
    match backing.kind() {
        ValueKind::Bytes(data) => Some(Rc::clone(data)),
        _ => None,
    }
}

/// The items of `iterable` for a `for` loop over it.  An exact list is
/// read in one go: the loops of the source never change the list they walk.
pub(super) fn items_of(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
    if let Some(items) = iterable.as_list() {
        return Ok(items.clone());
    }
    interp.collect_iterable(iterable)
}

/// `k, v = item` for a header pair.
pub(super) fn pair(interp: &mut Interpreter, item: &Value) -> Result<(Value, Value)> {
    if let Some([k, v]) = item.as_tuple() {
        return Ok((k.clone(), v.clone()));
    }
    let mut values = unpack(interp, item, 2)?;
    let v = values.pop().unwrap_or_else(Value::none);
    let k = values.pop().unwrap_or_else(Value::none);
    Ok((k, v))
}

/// `value.lower()`: native for an exact `str`.
pub(super) fn lower_value(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(text) = value.as_str() {
        return Ok(match lower(text) {
            std::borrow::Cow::Borrowed(_) => value.clone(),
            std::borrow::Cow::Owned(owned) => Value::string(owned),
        });
    }
    method(interp, value, "lower", &[])
}

/// `k.lower() == lname`, where `lname` is an already-lowered name.
pub(super) fn name_matches(interp: &mut Interpreter, k: &Value, lname: &Value) -> Result<bool> {
    if let (Some(key), Some(wanted)) = (k.as_str(), lname.as_str()) {
        return Ok(lower(key) == wanted);
    }
    let lowered = lower_value(interp, k)?;
    eq(interp, &lowered, lname)
}

/// `str(value)` as Rust text.
pub(super) fn str_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let converted = to_str(interp, value)?;
    Ok(text_of(&converted)
        .map(|t| t.into_owned())
        .unwrap_or_default())
}

/// `'%s...' % (args...)` when every argument is an exact `str`; the
/// interpreter's `%` otherwise.
pub(super) fn format_strs(interp: &mut Interpreter, fmt: &str, args: Vec<Value>) -> Result<Value> {
    if args.iter().all(|a| a.as_str().is_some()) {
        let mut out = String::with_capacity(fmt.len() + 16);
        let mut pieces = args.iter().map(|a| a.as_str().unwrap_or_default());
        let mut rest = fmt;
        while let Some(at) = rest.find("%s") {
            out.push_str(&rest[..at]);
            out.push_str(pieces.next().unwrap_or_default());
            rest = &rest[at + 2..];
        }
        out.push_str(rest);
        return Ok(Value::string(out));
    }
    crate::builtin_modules::email_parseaddr::support::percent(interp, fmt, args)
}

/// Python's `str.strip()` (Unicode whitespace) on a borrowed text.
pub(super) fn py_strip(text: &str) -> &str {
    let mut start = text.len();
    let mut end = 0;
    for (begin, next, cp) in code_points(text) {
        if !pyrust_builtins::string::is_python_space_cp(cp) {
            if start == text.len() {
                start = begin;
            }
            end = next;
        }
    }
    if start >= end { "" } else { &text[start..end] }
}

/// Python's `str.rstrip()`.
pub(super) fn py_rstrip(text: &str) -> &str {
    let mut end = 0;
    for (_, next, cp) in code_points(text) {
        if !pyrust_builtins::string::is_python_space_cp(cp) {
            end = next;
        }
    }
    &text[..end]
}

/// `text.encode('ascii', 'surrogateescape')`, `None` where it raises
/// `UnicodeEncodeError`.
pub(super) fn ascii_surrogateescape(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    for (_, _, cp) in code_points(text) {
        if cp < 0x80 {
            out.push(cp as u8);
        } else if (0xDC80..=0xDCFF).contains(&cp) {
            out.push((cp - 0xDC00) as u8);
        } else {
            return None;
        }
    }
    Some(out)
}

/// `value.encode('ascii', 'surrogateescape')`, `Ok(None)` where it raises
/// `UnicodeEncodeError`.
pub(super) fn encode_ascii_se(interp: &mut Interpreter, value: &Value) -> Result<Option<Value>> {
    if let Some(text) = value.as_str() {
        return Ok(ascii_surrogateescape(text).map(Value::bytes));
    }
    let result = try_except(interp, "UnicodeEncodeError", |interp| {
        method(interp, value, "encode", &[s("ascii"), s("surrogateescape")])
    })?;
    Ok(result.ok())
}

/// A new instance of the exception class `class` raised with `args`.
pub(super) fn raise_class(interp: &mut Interpreter, class: Value, args: &[Value]) -> PyError {
    match call(interp, class, args) {
        Ok(exception) => PyError::raised(exception),
        Err(error) => error,
    }
}

/// `raise <builtin exception>(*args)`.
pub(super) fn raise_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    match crate::builtin_modules::email_parseaddr::support::module_attr(interp, "builtins", name) {
        Ok(class) => raise_class(interp, class, args),
        Err(error) => error,
    }
}

/// `x.split('/')` unpacked into `maintype, subtype`.
pub(super) fn split_ctype(interp: &mut Interpreter, ctype: &Value) -> Result<(Value, Value)> {
    let parts = if let Some(text) = ctype.as_str() {
        Value::list(text.split('/').map(Value::string).collect())
    } else {
        method(interp, ctype, "split", &[s("/")])?
    };
    let mut values = unpack(interp, &parts, 2)?;
    let sub = values.pop().unwrap_or_else(Value::none);
    let main = values.pop().unwrap_or_else(Value::none);
    Ok((main, sub))
}
