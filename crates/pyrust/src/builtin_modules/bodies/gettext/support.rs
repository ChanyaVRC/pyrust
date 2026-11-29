//! Interpreter plumbing of the native `gettext` port: the per-interpreter
//! module state, the module globals the source reads at call time, CPython
//! `def` argument binding, the generic Python operations the source performs
//! on arbitrary objects, and the exceptions it raises.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Bound, Sig, bind};
use crate::builtin_modules::operator::{getitem_value, setitem_value};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, getattr_opt, is_int, method, str_text, truthy, try_except, type_error, value_error,
};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native functions of the most recently imported `gettext` module
/// share: its namespace (the source's module globals) and the hidden class of
/// the functions `c2py` returns.
struct State {
    module: Rc<RefCell<PyModule>>,
    function_class: ClassRc,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `_current_domain`, `_localedirs`, `_translations`, `_default_localedir`
//     and calls `translation`, `find`, `dgettext`, ... through its module
//     namespace at call time, so patching the module behaves as in CPython.
//     `c2py` builds its functions from a class the namespace does not show.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used (the hidden class of older functions stays alive in them).
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(module: Rc<RefCell<PyModule>>, function_class: ClassRc) {
    STATE.with(|slot| {
        *slot.borrow_mut() = Some(Rc::new(State {
            module,
            function_class,
        }));
    });
}

fn state() -> Result<Rc<State>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("gettext: module state is not initialised".into()))
}

/// A global of the `gettext` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let module = Rc::clone(&state()?.module);
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `global <name>; <name> = value`.
pub(super) fn set_global(name: &str, value: Value) -> Result<()> {
    let module = Rc::clone(&state()?.module);
    module.borrow_mut().insert_attr(name.to_string(), value);
    Ok(())
}

/// The hidden class of the functions `c2py` returns.
pub(super) fn function_class() -> Result<ClassRc> {
    Ok(Rc::clone(&state()?.function_class))
}

/// A native implementation of one of the module's functions.
pub(super) type NativeFn = fn(&mut Interpreter, &[ExpandedCallArg]) -> Result<Value>;

/// `<global name>(*args)`: the native implementation runs directly while the
/// module global still is this module's own function.
pub(super) fn call_global(
    interp: &mut Interpreter,
    name: &str,
    native: NativeFn,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let callee = global(name)?;
    let own = matches!(
        callee.kind(),
        ValueKind::BuiltinFunction(key) if key.strip_prefix("gettext.") == Some(name)
    );
    if own {
        return native(interp, args);
    }
    interp.call_function_expanded(callee, args)
}

// ---------------------------------------------------------------------------
// Frames and stack
// ---------------------------------------------------------------------------

/// One active Python frame of a natively implemented `def`, so recursion
/// limits trip where CPython's do.
pub(super) fn frame(interp: &Interpreter) -> Result<impl Sized + use<>> {
    interp.enter_native_frame()
}

/// Run a recursive step on a stack that grows on demand.
pub(super) fn with_stack<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(64 * 1024, 1024 * 1024, f)
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

pub(super) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

/// Bind `args` to `sig` the way CPython binds a Python `def`'s arguments.
pub(super) fn bind_args(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    bind(sig, args)
}

/// Positional call arguments.
pub(super) fn pos(values: &[Value]) -> Vec<ExpandedCallArg> {
    values
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect()
}

/// A keyword call argument.
pub(super) fn kw(name: &str, value: Value) -> ExpandedCallArg {
    ExpandedCallArg {
        name: Some(name.to_string()),
        value,
    }
}

// ---------------------------------------------------------------------------
// Generic operations
// ---------------------------------------------------------------------------

/// `builtins.<name>(*args)`.
pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let callee = interp.get_attr(&builtins, name)?;
    call(interp, callee, args)
}

/// `self.<name>`.
pub(super) fn attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    interp.get_attr(this, name)
}

/// `self.<name> = value`.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(this.clone(), name, value)
}

/// `a <op> b` for an arithmetic or comparison operator.
pub(super) fn binary(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `a == b` as a truth value, natively for `str`s and `int`s.
pub(super) fn equal(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(x == y);
    }
    let result = binary(interp, a, BinaryOp::Eq, b)?;
    truthy(interp, &result)
}

/// `a == <literal str>` as a truth value.
pub(super) fn equals_str(interp: &mut Interpreter, a: &Value, s: &str) -> Result<bool> {
    if let Some(text) = a.as_str() {
        return Ok(text == s);
    }
    equal(interp, a, &Value::string(s))
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let result = binary(interp, item, BinaryOp::In, container)?;
    truthy(interp, &result)
}

/// `str(value)`.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let text = call_builtin(interp, "str", std::slice::from_ref(value))?;
    Ok(str_text(&text).unwrap_or_default())
}

/// `len(value)`, saturated to `usize`.
pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<usize> {
    match value.kind() {
        ValueKind::Str(s) => return Ok(pyrust_core::str_codepoint_count(s)),
        ValueKind::Bytes(b) => return Ok(b.len()),
        ValueKind::List(items) => return Ok(items.len()),
        ValueKind::Tuple(items) => return Ok(items.len()),
        _ => {}
    }
    let n = call_builtin(interp, "len", std::slice::from_ref(value))?;
    Ok(match n.kind() {
        ValueKind::Int(n) => usize::try_from(n).unwrap_or(0),
        ValueKind::Bool(b) => usize::from(b),
        _ => usize::MAX,
    })
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    getitem_value(interp, obj.clone(), key)
}

/// `obj[key] = value`.
pub(super) fn setitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: Value,
    value: Value,
) -> Result<()> {
    setitem_value(interp, obj.clone(), key, value).map(|_| ())
}

/// `list(iterable)`.
pub(super) fn collect(interp: &mut Interpreter, value: &Value) -> Result<Vec<Value>> {
    if let Some(items) = value.list_with(Vec::clone) {
        return Ok(items);
    }
    if let Some(items) = value.as_tuple() {
        return Ok(items.to_vec());
    }
    interp.collect_iterable(value)
}

/// `a, b = value`.
pub(super) fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    if !is_iterable_hint(value) {
        return Err(type_error(format!(
            "cannot unpack non-iterable {} object",
            crate::interpreter::value_type_name_str(value)
        )));
    }
    let items = collect(interp, value)?;
    match <[Value; 2]>::try_from(items) {
        Ok([a, b]) => Ok((a, b)),
        Err(items) if items.len() < 2 => Err(value_error(format!(
            "not enough values to unpack (expected 2, got {})",
            items.len()
        ))),
        Err(_) => Err(value_error("too many values to unpack (expected 2)")),
    }
}

fn is_iterable_hint(value: &Value) -> bool {
    !matches!(
        value.kind(),
        ValueKind::None | ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::Float(_)
    )
}

/// Python's `str.strip()` (CPython's `Py_UNICODE_ISSPACE` set).
pub(super) fn py_strip(s: &str) -> &str {
    use pyrust_builtins::string::is_python_space_cp;
    let mut start = 0;
    while let Some((cp, next)) = pyrust_core::cesu8_next_codepoint(s, start)
        && is_python_space_cp(cp)
    {
        start = next;
    }
    let mut end = s.len();
    while end > start
        && let Some((cp, prev)) = pyrust_core::cesu8_prev_codepoint(s, end)
        && is_python_space_cp(cp)
    {
        end = prev;
    }
    &s[start..end]
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

/// A new instance of the builtin exception class `name`.
pub(super) fn new_exception(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let class = lookup_exc_class(name)
        .ok_or_else(|| PyError::runtime(format!("gettext: missing builtin {name}")))?;
    call(interp, Value::py_class(class), args)
}

/// `raise <builtin exception class>(*args)`.
pub(super) fn raise_new(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    match new_exception(interp, name, args) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

/// `raise OSError(0, msg, filename)`.
pub(super) fn os_error(interp: &mut Interpreter, msg: String, filename: &Value) -> PyError {
    raise_new(
        interp,
        "OSError",
        &[Value::int(0), Value::string(msg), filename.clone()],
    )
}

/// `IndexError('list index out of range')`.
pub(super) fn index_error() -> PyError {
    PyError::named("IndexError", "list index out of range")
}

/// The handled exception `context` as the `__context__` of `exc`, as raising
/// inside an `except` clause chains it.
fn chain_context(interp: &mut Interpreter, exc: &Value, context: PyError) {
    let Ok(context) = interp.materialize_pyerror(context) else {
        return;
    };
    if let Some(outer) = interp.active_exception.clone()
        && !outer.is_identical_to(&context)
        && interp
            .get_attr(&context, "__context__")
            .is_ok_and(|c| c.is_none())
    {
        let _ = interp.assign_attr(context.clone(), "__context__", outer);
    }
    let _ = interp.assign_attr(exc.clone(), "__context__", context);
}

/// `raise <class>(msg)` inside `except: ...` handling `context`.
pub(super) fn raise_while_handling(
    interp: &mut Interpreter,
    class: &str,
    msg: &str,
    context: PyError,
) -> PyError {
    let err = raise_new(interp, class, &[Value::string(msg)]);
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return err;
    };
    chain_context(interp, &exc, context);
    PyError::raised(exc)
}

/// `raise <class>(msg) from None` inside `except: ...` handling `context`.
pub(super) fn raise_from_none(
    interp: &mut Interpreter,
    class: &str,
    msg: &str,
    context: PyError,
) -> PyError {
    let err = raise_new(interp, class, &[Value::string(msg)]);
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return err;
    };
    chain_context(interp, &exc, context);
    let _ = interp.assign_attr(exc.clone(), "__cause__", Value::none());
    let _ = interp.assign_attr(exc.clone(), "__suppress_context__", Value::bool_(true));
    PyError::raised(exc)
}

/// The error `struct.unpack(fmt, data)` raises for a too-short buffer.
pub(super) fn struct_unpack_error(interp: &mut Interpreter, fmt: &str, data: Value) -> PyError {
    let result = interp.load_module("struct").and_then(|module| {
        let unpack = interp.get_attr(&module, "unpack")?;
        call(interp, unpack, &[Value::string(fmt), data])
    });
    match result {
        Err(err) => err,
        Ok(_) => PyError::runtime(format!("gettext: unpack({fmt:?}) unexpectedly succeeded")),
    }
}
