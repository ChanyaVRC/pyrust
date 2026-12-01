//! Interpreter plumbing of the native `traceback` port: the per-interpreter
//! module state, the module globals the source reads at call time, generic
//! Python operations with native fast paths for `str` / `int`, Python-exact
//! text primitives (surrogate safe), and lazy native generators with
//! `yield from` delegation.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    Interpreter, ProviderGenOp, ProviderIterator, builtin_data_backing, is_stop_iteration_error,
    make_iterator, value_type_name_str,
};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, hasattr, repr_of, swallow, truthy, try_except, type_error,
};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native functions of the most recently imported `traceback`
/// module share.
pub(super) struct Generation {
    /// The module namespace: the source's globals.
    pub(super) module: Rc<RefCell<PyModule>>,
    /// The `_sentinel` object the `def`s captured as their default.
    pub(super) sentinel: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `StackSummary`, `FrameSummary`, `TracebackException`, `linecache`,
//     `sys`, `_sentinel`, ... through its module namespace at call time, and
//     its `def`s captured `_sentinel` as a default value.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module and its `_sentinel`, no user data.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<Generation>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(generation: Generation) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(generation)));
}

pub(super) fn generation() -> Result<Rc<Generation>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("traceback: module is not initialised".into()))
}

/// A global of the `traceback` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let generation = generation()?;
    let value = generation.module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `global.attr` for a module global such as `linecache` or `sys`.
pub(super) fn global_attr(
    interp: &mut Interpreter,
    global_name: &str,
    attr: &str,
) -> Result<Value> {
    let module = global(global_name)?;
    interp.get_attr(&module, attr)
}

/// The `_sentinel` default captured by the `def`s.
pub(super) fn default_sentinel() -> Result<Value> {
    Ok(generation()?.sentinel.clone())
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

/// `builtins.<name>`, looked up at call time.
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `builtins.<name>(*pos)`.
pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let callee = builtin(interp, name)?;
    call(interp, callee, pos)
}

/// `target.name(*pos)`.
pub(super) fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call(interp, callee, pos)
}

/// `target.name(*pos, **kw)`.
pub(super) fn call_method_kw(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_kw(interp, callee, pos, kw)
}

/// `target.name = value`.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

/// `print(item, file=file, end="")`.
pub(super) fn print_item(interp: &mut Interpreter, item: Value, file: &Value) -> Result<()> {
    let print = builtin(interp, "print")?;
    call_kw(
        interp,
        print,
        &[item],
        &[("file", file.clone()), ("end", Value::string(""))],
    )?;
    Ok(())
}

/// `sys.stderr` when `file` is `None`.
pub(super) fn file_or_stderr(interp: &mut Interpreter, file: Value) -> Result<Value> {
    if file.is_none() {
        global_attr(interp, "sys", "stderr")
    } else {
        Ok(file)
    }
}

/// `sys._getframe()` from native code: the innermost Python frame, which is
/// the frame of the caller of the native `def`.
pub(super) fn caller_frame(interp: &mut Interpreter) -> Result<Value> {
    let getframe = global_attr(interp, "sys", "_getframe")?;
    call(interp, getframe, &[])
}

// ---------------------------------------------------------------------------
// Generic operations
// ---------------------------------------------------------------------------

/// `type(value)`.
pub(super) fn type_of(value: &Value) -> Value {
    crate::interpreter::value_class(value)
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

/// `isinstance(value, cls)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, cls: &Value) -> Result<bool> {
    let result = call_builtin(interp, "isinstance", &[value.clone(), cls.clone()])?;
    truthy(interp, &result)
}

/// `isinstance(value, <builtin name>)`.
pub(super) fn isinstance_builtin(
    interp: &mut Interpreter,
    value: &Value,
    name: &str,
) -> Result<bool> {
    let cls = builtin(interp, name)?;
    isinstance(interp, value, &cls)
}

/// `issubclass(cls, <builtin name>)`.
pub(super) fn issubclass_builtin(
    interp: &mut Interpreter,
    cls: &Value,
    name: &str,
) -> Result<bool> {
    let base = builtin(interp, name)?;
    let result = call_builtin(interp, "issubclass", &[cls.clone(), base])?;
    truthy(interp, &result)
}

/// `id(value)`.
pub(super) fn id_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    call_builtin(interp, "id", std::slice::from_ref(value))
}

/// `a <op> b`, natively for two `int`s.
pub(super) fn binop(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        let native = match op {
            BinaryOp::Add => x.checked_add(y).map(Value::int),
            BinaryOp::Sub => x.checked_sub(y).map(Value::int),
            BinaryOp::Mul => x.checked_mul(y).map(Value::int),
            BinaryOp::FloorDiv if y > 0 => Some(Value::int(x.div_euclid(y))),
            BinaryOp::Lt => Some(Value::bool_(x < y)),
            BinaryOp::Le => Some(Value::bool_(x <= y)),
            BinaryOp::Gt => Some(Value::bool_(x > y)),
            BinaryOp::Ge => Some(Value::bool_(x >= y)),
            BinaryOp::Eq => Some(Value::bool_(x == y)),
            BinaryOp::Ne => Some(Value::bool_(x != y)),
            _ => None,
        };
        if let Some(value) = native {
            return Ok(value);
        }
    }
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        match op {
            BinaryOp::Eq => return Ok(Value::bool_(x == y)),
            BinaryOp::Ne => return Ok(Value::bool_(x != y)),
            BinaryOp::Add => {
                let mut out = String::with_capacity(x.len() + y.len());
                out.push_str(x);
                out.push_str(y);
                return Ok(Value::string(out));
            }
            _ => {}
        }
    }
    if let (BinaryOp::Mul, Some(x), ValueKind::Int(n)) = (op, a.as_str(), b.kind())
        && let Ok(n) = usize::try_from(n.max(0))
        && x.len().saturating_mul(n) <= 1 << 20
    {
        return Ok(Value::string(x.repeat(n)));
    }
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `a <op> b` as a truth value.
pub(super) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    let result = binop(interp, a, op, b)?;
    truthy(interp, &result)
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key)
}

/// `obj[lo:hi]` (either bound may be Python `None`).
pub(super) fn slice(interp: &mut Interpreter, obj: &Value, lo: Value, hi: Value) -> Result<Value> {
    let lo = (!lo.is_none()).then_some(lo);
    let hi = (!hi.is_none()).then_some(hi);
    let key = crate::interpreter::make_slice_value(lo, hi, None);
    getitem(interp, obj, key)
}

/// `len(obj)`.
pub(super) fn len(interp: &mut Interpreter, obj: &Value) -> Result<i64> {
    if let Some(text) = obj.as_str()
        && let Some(n) = char_len(text)
    {
        return Ok(n);
    }
    interp.object_len(obj)
}

/// An exact `int` (or `bool`) as an `i64`.
pub(super) fn small_int(value: &Value) -> Option<i64> {
    match value.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => None,
    }
}

/// The text of a `str` (or `str` subclass instance).
pub(super) fn text_of(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    builtin_data_backing(value).and_then(|backing| backing.as_str().map(str::to_string))
}

/// `format(value, '')` (one `{}` field of `str.format`), as text.
pub(super) fn format_field(interp: &mut Interpreter, value: &Value) -> Result<String> {
    match value.kind() {
        ValueKind::Str(s) => return Ok(s.to_string()),
        ValueKind::Int(n) => return Ok(n.to_string()),
        ValueKind::None => return Ok("None".to_string()),
        ValueKind::Bool(b) => return Ok(if b { "True" } else { "False" }.to_string()),
        _ => {}
    }
    let formatted = call_builtin(interp, "format", std::slice::from_ref(value))?;
    Ok(text_of(&formatted).unwrap_or_default())
}

/// `sep.join(items)`, natively when every item is an exact `str`.
pub(super) fn join(interp: &mut Interpreter, sep: &str, items: Vec<Value>) -> Result<Value> {
    if items.iter().all(|item| item.as_str().is_some()) {
        let parts: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
        return Ok(Value::string(parts.join(sep)));
    }
    call_method(interp, &Value::string(sep), "join", &[Value::list(items)])
}

/// A lazily stepped Python iterator.
pub(crate) struct PyIter(Value);

impl PyIter {
    /// `iter(value)`.
    pub(crate) fn new(interp: &mut Interpreter, value: &Value) -> Result<Self> {
        Ok(Self(make_iterator(interp, value)?))
    }

    /// `next(it)`, `None` at exhaustion.  The `StopIteration` a user
    /// `__next__` raised is handled here (the source's `for` loop), so the
    /// traceback frames it captured while unwinding are dropped.
    pub(crate) fn next(&self, interp: &mut Interpreter) -> Result<Option<Value>> {
        let saved = (pyrust_core::captured_error_frames_len() > 0)
            .then(pyrust_core::clone_captured_error_frames);
        match interp.call_next(&self.0, None) {
            Ok(value) => Ok(Some(value)),
            Err(err) if is_stop_iteration_error(&err) => {
                pyrust_core::reset_captured_error_frames();
                for frame in saved.into_iter().flatten().rev() {
                    pyrust_core::record_traceback_frame(frame);
                }
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    pub(crate) fn value(&self) -> &Value {
        &self.0
    }
}

/// The items of a `tuple` or tuple-subclass instance.
pub(super) fn tuple_items(value: &Value) -> Option<Vec<Value>> {
    if let Some(items) = value.as_tuple() {
        return Some(items.to_vec());
    }
    builtin_data_backing(value).and_then(|backing| backing.as_tuple().map(<[Value]>::to_vec))
}

/// `a, b, ... = value` with CPython's unpacking errors.
pub(crate) fn unpack(
    interp: &mut Interpreter,
    value: &Value,
    expected: usize,
) -> Result<Vec<Value>> {
    let items = match tuple_items(value) {
        Some(items) => items,
        None => {
            let iter = match try_except(interp, "TypeError", |interp| make_iterator(interp, value))?
            {
                Ok(iter) => PyIter(iter),
                Err(_) => {
                    return Err(type_error(format!(
                        "cannot unpack non-iterable {} object",
                        type_name(value)
                    )));
                }
            };
            // Like UNPACK_SEQUENCE: stop after one item too many.
            let mut items = Vec::with_capacity(expected);
            while let Some(item) = iter.next(interp)? {
                items.push(item);
                if items.len() > expected {
                    break;
                }
            }
            items
        }
    };
    if items.len() < expected {
        return Err(value_error(format!(
            "not enough values to unpack (expected {expected}, got {})",
            items.len()
        )));
    }
    if items.len() > expected {
        return Err(value_error(format!(
            "too many values to unpack (expected {expected})"
        )));
    }
    Ok(items)
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

/// `str.isspace()` of one character.
pub(super) fn is_py_space(c: char) -> bool {
    pyrust_builtins::string::is_python_space_cp(c as u32)
}

/// The text when it is genuine UTF-8 (no lone surrogates), so that every
/// `char`-based std API is sound on it.
pub(super) fn plain(text: &str) -> Option<&str> {
    (text.is_ascii() || !pyrust_core::str_has_surrogates(text)).then_some(text)
}

/// `len(text)` for surrogate-free text.
pub(super) fn char_len(text: &str) -> Option<i64> {
    if text.is_ascii() {
        return i64::try_from(text.len()).ok();
    }
    let text = plain(text)?;
    i64::try_from(text.chars().count()).ok()
}

/// `value.strip()` / `.lstrip()` / `.rstrip()` with `str`'s whitespace set.
#[derive(Clone, Copy)]
pub(super) enum Strip {
    Both,
    Left,
    Right,
}

impl Strip {
    fn method(self) -> &'static str {
        match self {
            Self::Both => "strip",
            Self::Left => "lstrip",
            Self::Right => "rstrip",
        }
    }

    fn apply(self, text: &str) -> &str {
        match self {
            Self::Both => text.trim_matches(is_py_space),
            Self::Left => text.trim_start_matches(is_py_space),
            Self::Right => text.trim_end_matches(is_py_space),
        }
    }
}

/// `value.strip()` (or `lstrip` / `rstrip`), natively for an exact `str`.
pub(super) fn strip(interp: &mut Interpreter, value: &Value, how: Strip) -> Result<Value> {
    if let Some(text) = value.as_str().and_then(plain) {
        return Ok(Value::string(how.apply(text)));
    }
    call_method(interp, value, how.method(), &[])
}

/// `text.splitlines(True)`: byte based, so lone surrogates are copied
/// through untouched.
pub(super) fn splitlines_keepends(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let eol = match bytes[i] {
            b'\n' | 0x0b | 0x0c | 0x1c | 0x1d | 0x1e => 1,
            b'\r' => {
                if bytes.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                }
            }
            0xC2 if bytes.get(i + 1) == Some(&0x85) => 2,
            0xE2 if bytes.get(i + 1) == Some(&0x80)
                && matches!(bytes.get(i + 2), Some(0xA8 | 0xA9)) =>
            {
                3
            }
            _ => 0,
        };
        if eol > 0 {
            lines.push(&text[start..i + eol]);
            i += eol;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `textwrap.indent(text, prefix, lambda line: True)`.
pub(super) fn indent_all(interp: &mut Interpreter, text: &Value, prefix: &Value) -> Result<Value> {
    if let (Some(body), Some(head)) = (text.as_str(), prefix.as_str()) {
        let mut out = String::with_capacity(body.len() + head.len());
        for line in splitlines_keepends(body) {
            out.push_str(head);
            out.push_str(line);
        }
        return Ok(Value::string(out));
    }
    // The source's generic path: `''.join(prefix + line for line in
    // text.splitlines(True))`.
    let lines = call_method(interp, text, "splitlines", &[Value::bool_(true)])?;
    let iter = PyIter::new(interp, &lines)?;
    let mut parts = Vec::new();
    while let Some(line) = iter.next(interp)? {
        parts.push(binop(interp, prefix, BinaryOp::Add, &line)?);
    }
    join(interp, "", parts)
}

// ---------------------------------------------------------------------------
// `_safe_string`
// ---------------------------------------------------------------------------

/// The `func` of `_safe_string(value, what, func=str)`.
pub(super) enum SafeFunc {
    Str,
    Repr,
    Other(Value),
}

/// `_safe_string(value, what, func)`: `func(value)`, or
/// `'<{what} {func.__name__}() failed>'` when it raises anything (the
/// source's bare `except:`).
pub(super) fn safe_string(
    interp: &mut Interpreter,
    value: &Value,
    what: &Value,
    func: &SafeFunc,
) -> Result<Value> {
    if let (SafeFunc::Str, Some(_)) = (func, value.as_str()) {
        return Ok(value.clone());
    }
    let attempt = swallow(|| match func {
        SafeFunc::Str => call_builtin(interp, "str", std::slice::from_ref(value)),
        SafeFunc::Repr => repr_of(interp, value).map(Value::string),
        SafeFunc::Other(callee) => call(interp, callee.clone(), std::slice::from_ref(value)),
    });
    if let Some(text) = attempt {
        return Ok(text);
    }
    let name = match func {
        SafeFunc::Str => "str".to_string(),
        SafeFunc::Repr => "repr".to_string(),
        SafeFunc::Other(callee) => {
            let name = interp.get_attr(callee, "__name__")?;
            format_field(interp, &name)?
        }
    };
    let what = format_field(interp, what)?;
    Ok(Value::string(format!("<{what} {name}() failed>")))
}

/// `_safe_string(value, what)` for a literal `what`.
pub(super) fn safe_str(interp: &mut Interpreter, value: &Value, what: &str) -> Result<Value> {
    safe_string(interp, value, &Value::string(what), &SafeFunc::Str)
}

// ---------------------------------------------------------------------------
// Lazy generators
// ---------------------------------------------------------------------------

/// The body of a native generator: `step` runs it to its next `yield`
/// (`None` once it returns).
pub(crate) trait GenBody: 'static {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>>;

    /// The iterator a `yield from` is delegating to, so that `throw()` and
    /// `close()` can be forwarded to it.
    fn delegate(&mut self) -> Option<&mut Option<PyIter>> {
        None
    }
}

/// `yield from` one step: the subiterator's next value, or `None` (and the
/// delegation ends) once it is exhausted.
pub(crate) fn drive(interp: &mut Interpreter, sub: &mut Option<PyIter>) -> Result<Option<Value>> {
    let Some(iter) = sub.as_ref() else {
        return Ok(None);
    };
    match iter.next(interp)? {
        Some(value) => Ok(Some(value)),
        None => {
            *sub = None;
            Ok(None)
        }
    }
}

/// The state of a native generator: the body while suspended (`None` while
/// it runs), and whether it has started and finished.
pub(super) struct GenSlot<T> {
    pub(super) body: Option<T>,
    started: bool,
    done: bool,
}

impl<T> GenSlot<T> {
    pub(super) fn started(&self) -> bool {
        self.started
    }
}

type StateRc = Rc<RefCell<Box<dyn std::any::Any>>>;

fn slot_error() -> PyError {
    PyError::runtime("internal: traceback generator state".to_string())
}

fn running_error() -> PyError {
    value_error("generator already executing")
}

/// Take the body out of the slot for one resumption.
fn take_body<T: GenBody>(state_rc: &StateRc) -> Result<Option<T>> {
    let mut state = state_rc.borrow_mut();
    let slot = state.downcast_mut::<GenSlot<T>>().ok_or_else(slot_error)?;
    if slot.done {
        return Ok(None);
    }
    slot.started = true;
    match slot.body.take() {
        Some(body) => Ok(Some(body)),
        None => Err(running_error()),
    }
}

/// Put the body back after a resumption (or mark the generator finished).
fn put_body<T: GenBody>(state_rc: &StateRc, body: T, finished: bool) {
    let mut state = state_rc.borrow_mut();
    if let Some(slot) = state.downcast_mut::<GenSlot<T>>() {
        if finished {
            slot.done = true;
        } else {
            slot.body = Some(body);
        }
    }
}

fn run<T: GenBody>(
    interp: &mut Interpreter,
    state_rc: &StateRc,
    mut body: T,
) -> Result<Option<Value>> {
    let result = body.step(interp);
    // An exhausted generator and one that raised are both finished.
    let finished = !matches!(result, Ok(Some(_)));
    put_body(state_rc, body, finished);
    result
}

fn advance<T: GenBody>(interp: &mut Interpreter, state_rc: &StateRc) -> Result<Option<Value>> {
    match take_body::<T>(state_rc)? {
        Some(body) => run(interp, state_rc, body),
        None => Ok(None),
    }
}

/// `send()` / `throw()` / `close()` of a native generator.
fn generator_op<T: GenBody>(
    interp: &mut Interpreter,
    state_rc: &StateRc,
    op: ProviderGenOp,
) -> Result<Option<Value>> {
    match op {
        ProviderGenOp::Send(value) => {
            let fresh = state_rc
                .borrow()
                .downcast_ref::<GenSlot<T>>()
                .is_some_and(|slot| !slot.started && !slot.done);
            if fresh && !value.is_none() {
                return Err(type_error(
                    "can't send non-None value to a just-started generator",
                ));
            }
            advance::<T>(interp, state_rc)
        }
        ProviderGenOp::Throw(err) => {
            let Some(mut body) = take_body::<T>(state_rc)? else {
                return Err(err);
            };
            let sub = body.delegate().and_then(Option::take);
            let Some(sub) = sub else {
                // The source's generators catch nothing at a `yield`.
                put_body(state_rc, body, true);
                return Err(err);
            };
            let thrower = match getattr_opt(interp, sub.value(), "throw") {
                Ok(Some(thrower)) => thrower,
                Ok(None) => {
                    put_body(state_rc, body, true);
                    return Err(err);
                }
                Err(lookup) => {
                    put_body(state_rc, body, true);
                    return Err(lookup);
                }
            };
            let exc = match interp.materialize_pyerror(err) {
                Ok(exc) => exc,
                Err(err) => {
                    put_body(state_rc, body, true);
                    return Err(err);
                }
            };
            match call(interp, thrower, &[exc]) {
                Ok(value) => {
                    if let Some(slot) = body.delegate() {
                        *slot = Some(sub);
                    }
                    put_body(state_rc, body, false);
                    Ok(Some(value))
                }
                // The subiterator finished: the `yield from` completes.
                Err(stop) if is_stop_iteration_error(&stop) => run(interp, state_rc, body),
                Err(other) => {
                    put_body(state_rc, body, true);
                    Err(other)
                }
            }
        }
        ProviderGenOp::Close => {
            let Some(mut body) = take_body::<T>(state_rc)? else {
                return Ok(None);
            };
            let sub = body.delegate().and_then(Option::take);
            put_body(state_rc, body, true);
            if let Some(sub) = sub
                && let Some(closer) = getattr_opt(interp, sub.value(), "close")?
            {
                call(interp, closer, &[])?;
            }
            Ok(None)
        }
    }
}

/// A lazy Python `generator` object running `body`.
pub(crate) fn generator<T: GenBody>(body: T) -> Value {
    let slot = GenSlot {
        body: Some(body),
        started: false,
        done: false,
    };
    Value::generator(Box::new(
        ProviderIterator::new(Box::new(slot), advance::<T>, "generator", "generator", None)
            .with_generator_protocol(generator_op::<T>),
    ))
}

/// Run `f` on the suspended body of a native generator of type `T`.
pub(super) fn with_generator<T: GenBody, R>(
    value: &Value,
    f: impl FnOnce(&mut GenSlot<T>) -> R,
) -> Option<R> {
    let ValueKind::Generator(cell) = value.kind() else {
        return None;
    };
    let borrow = cell.try_borrow().ok()?;
    let provider = borrow.downcast_ref::<ProviderIterator>()?;
    let mut state = provider.state_rc().try_borrow_mut().ok()?;
    let slot = state.downcast_mut::<GenSlot<T>>()?;
    Some(f(slot))
}
