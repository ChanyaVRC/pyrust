//! Interpreter plumbing for the native `difflib` port: calls, truth values,
//! comparisons and arithmetic with `int` fast paths, sequence access,
//! `str` / `repr` text, lazy iteration, exception chaining, and the
//! per-interpreter module state.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::operator::{getitem_value, setitem_value};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, is_stop_iteration_error, make_iterator,
    make_slice_value,
};
use crate::value::{InstanceAttrs, PyClass, PyInstance, Value, ValueKind};

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

/// One active Python frame of a natively implemented `def`.
pub(super) fn frame(interp: &Interpreter) -> Result<impl Sized + use<>> {
    interp.enter_native_frame()
}

// --- per-interpreter state ---------------------------------------------------

/// The objects the module created at import that later calls compare
/// against (`is` checks of the stock classes) or construct (`Match`).
pub(super) struct State {
    pub(super) match_class: Rc<RefCell<PyClass>>,
    pub(super) sequence_matcher: Value,
    pub(super) differ: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: `find_longest_match` builds `Match` instances, and the module
//     functions run natively only while `difflib.SequenceMatcher` /
//     `Differ` still are this module's own classes.
// (b) Every generation is kept (a re-import after `del sys.modules[...]`
//     creates new classes and old instances keep working); the newest one is
//     used for new objects.  The entries are classes, not user data.
pyrust_core::gil_local! {
    static STATES: RefCell<Vec<Rc<State>>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn install_state(state: State) {
    STATES.with(|states| states.borrow_mut().push(Rc::new(state)));
}

pub(super) fn state() -> Result<Rc<State>> {
    STATES
        .with(|states| states.borrow().last().cloned())
        .ok_or_else(|| PyError::runtime("difflib: module state not initialised".to_string()))
}

/// `value` is one generation's stock `SequenceMatcher` / `Differ` class.
pub(super) fn is_stock(value: &Value, pick: fn(&State) -> &Value) -> bool {
    STATES.with(|states| {
        states
            .borrow()
            .iter()
            .any(|state| pick(state).is_identical_to(value))
    })
}

/// `class` is (a subclass of) one generation's stock `SequenceMatcher` /
/// `Differ` class.
pub(super) fn is_stock_subclass(class: &Rc<RefCell<PyClass>>, pick: fn(&State) -> &Value) -> bool {
    STATES.with(|states| {
        states
            .borrow()
            .iter()
            .any(|state| match pick(state).kind() {
                ValueKind::PyClass(stock) => crate::interpreter::class_is_subclass_of(class, stock),
                _ => false,
            })
    })
}

/// A global of the `difflib` module, read when the source reads it so that
/// patching the module behaves as in CPython.
pub(super) fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = interp.load_module("difflib")?;
    interp.get_attr(&module, name)
}

/// `Match(a, b, size)`.
pub(super) fn make_match(a: Value, b: Value, size: Value) -> Result<Value> {
    let class = state()?.match_class.clone();
    let mut attrs = InstanceAttrs::new();
    attrs.set_builtin_data(Value::tuple(vec![a, b, size]));
    Ok(Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs,
    }))))
}

pub(super) fn usize_value(n: usize) -> Value {
    Value::int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// `Match(i, j, k)` from native indices.
pub(super) fn match_of(i: usize, j: usize, k: usize) -> Result<Value> {
    make_match(usize_value(i), usize_value(j), usize_value(k))
}

// --- calls ---------------------------------------------------------------------

pub(super) fn positional(pos: &[Value]) -> Vec<ExpandedCallArg> {
    pos.iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect()
}

/// `callee(*pos)`.
pub(super) fn call(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    interp.call_function_expanded(callee, &positional(pos))
}

/// `callee(*pos, **kw)`.
pub(super) fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut args = positional(pos);
    args.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some((*name).to_string()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &args)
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

/// `builtins.<name>(*pos)`.
pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let callee = interp.get_attr(&builtins, name)?;
    call(interp, callee, pos)
}

pub(super) fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::Bool(b) => Ok(b),
        ValueKind::None => Ok(false),
        ValueKind::Int(n) => Ok(n != 0),
        _ => interp.truthy_value(value),
    }
}

// --- numbers ---------------------------------------------------------------------

/// `int(value)` for an exact `int` / `bool`.
pub(super) fn small_int(value: &Value) -> Option<i64> {
    match value.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => None,
    }
}

/// `a <op> b` as a truth value.
pub(super) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    if let (Some(x), Some(y)) = (small_int(a), small_int(b)) {
        let fast = match op {
            BinaryOp::Lt => Some(x < y),
            BinaryOp::Le => Some(x <= y),
            BinaryOp::Gt => Some(x > y),
            BinaryOp::Ge => Some(x >= y),
            BinaryOp::Eq => Some(x == y),
            BinaryOp::Ne => Some(x != y),
            _ => None,
        };
        if let Some(result) = fast {
            return Ok(result);
        }
    }
    let result = interp.eval_binary(a.clone(), op, b.clone())?;
    truthy(interp, &result)
}

/// `a <op> b`.
pub(super) fn arith(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    if let (Some(x), Some(y)) = (small_int(a), small_int(b)) {
        let fast = match op {
            BinaryOp::Add => x.checked_add(y),
            BinaryOp::Sub => x.checked_sub(y),
            _ => None,
        };
        if let Some(result) = fast {
            return Ok(Value::int(result));
        }
    }
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `max(a, b)` (the first of equal values wins).
pub(super) fn max2(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    Ok(if compare(interp, b, BinaryOp::Gt, a)? {
        b.clone()
    } else {
        a.clone()
    })
}

/// `min(a, b)` (the first of equal values wins).
pub(super) fn min2(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    Ok(if compare(interp, b, BinaryOp::Lt, a)? {
        b.clone()
    } else {
        a.clone()
    })
}

/// `operator.index(value)` as an `i64`, for `range()` bounds.
pub(super) fn index_i64(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let Some(n) = small_int(value) {
        return Ok(n);
    }
    if matches!(value.kind(), ValueKind::BigInt(_)) {
        return Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t".to_string(),
        ));
    }
    let index = interp.load_module("operator")?;
    let index = interp.get_attr(&index, "index")?;
    let result = call(interp, index, std::slice::from_ref(value));
    match result {
        Ok(n) => small_int(&n).ok_or_else(|| {
            PyError::named(
                "OverflowError",
                "Python int too large to convert to C ssize_t".to_string(),
            )
        }),
        Err(err) if err.class_name_is("TypeError") => Err(type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            type_name(value)
        ))),
        Err(err) => Err(err),
    }
}

/// `2.0 * matches / length` or `1.0` (`_calculate_ratio`).
pub(super) fn ratio_value(matches: usize, length: usize) -> Value {
    Value::float(if length > 0 {
        2.0 * matches as f64 / length as f64
    } else {
        1.0
    })
}

// --- text --------------------------------------------------------------------------

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    crate::interpreter::value_type_name_str(value).into_owned()
}

/// The text of a `str` or `str` subclass instance.
pub(super) fn str_of(value: &Value) -> Option<String> {
    match value.kind() {
        ValueKind::Str(s) => Some(s.to_string()),
        _ => builtin_data_backing(value).and_then(|backing| backing.as_str().map(str::to_string)),
    }
}

/// `isinstance(value, str)`.
pub(super) fn is_str(value: &Value) -> bool {
    value.is_str() || builtin_data_backing(value).is_some_and(|backing| backing.is_str())
}

/// `str(value)` (`'%s' % value`).
pub(super) fn str_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let ValueKind::Str(s) = value.kind() {
        return Ok(s.to_string());
    }
    let text = call_builtin(interp, "str", std::slice::from_ref(value))?;
    Ok(str_of(&text).unwrap_or_default())
}

/// `fmt % args` through the interpreter's `%` operator.
pub(super) fn percent(interp: &mut Interpreter, fmt: &str, args: Value) -> Result<Value> {
    interp.eval_binary(Value::string(fmt), BinaryOp::Mod, args)
}

/// `prefix + value` for a literal `str` prefix.
pub(super) fn prefixed(interp: &mut Interpreter, prefix: &str, value: &Value) -> Result<Value> {
    if let Some(text) = value.as_str() {
        let mut out = String::with_capacity(prefix.len() + text.len());
        out.push_str(prefix);
        out.push_str(text);
        return Ok(Value::string(out));
    }
    interp.eval_binary(Value::string(prefix), BinaryOp::Add, value.clone())
}

/// `a == b` as a truth value, natively for `str`s and `int`s.
pub(super) fn equal(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    // `==` is not short-circuited by identity, but an identical builtin value
    // that cannot hold a NaN (and has no user `__eq__`) equals itself.
    if a.is_identical_to(b)
        && matches!(
            a.kind(),
            ValueKind::None
                | ValueKind::Bool(_)
                | ValueKind::Int(_)
                | ValueKind::BigInt(_)
                | ValueKind::Bytes(_)
        )
    {
        return Ok(true);
    }
    compare(interp, a, BinaryOp::Eq, b)
}

// --- sequences ----------------------------------------------------------------------

/// `len(value)`.
pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<usize> {
    match value.kind() {
        ValueKind::Str(s) => return Ok(char_count(s)),
        ValueKind::List(items) => return Ok(items.len()),
        ValueKind::Tuple(items) => return Ok(items.len()),
        ValueKind::Dict(d) => return Ok(d.len()),
        ValueKind::Set(s) => return Ok(s.len()),
        ValueKind::Bytes(b) => return Ok(b.len()),
        _ => {}
    }
    let n = call_builtin(interp, "len", std::slice::from_ref(value))?;
    Ok(usize::try_from(small_int(&n).unwrap_or(0)).unwrap_or(0))
}

pub(super) fn char_count(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.chars().count()
    }
}

/// `seq[index]`.
pub(super) fn item(interp: &mut Interpreter, seq: &Value, index: i64) -> Result<Value> {
    if let Some(Some(found)) = seq.list_with(|items| {
        usize::try_from(index)
            .ok()
            .and_then(|i| items.get(i).cloned())
    }) {
        return Ok(found);
    }
    if let Some(items) = seq.as_tuple()
        && let Some(found) = usize::try_from(index).ok().and_then(|i| items.get(i))
    {
        return Ok(found.clone());
    }
    getitem_value(interp, seq.clone(), Value::int(index))
}

/// `seq[index]` with a Python index object.
pub(super) fn item_at(interp: &mut Interpreter, seq: &Value, index: &Value) -> Result<Value> {
    if let Some(i) = small_int(index)
        && i >= 0
    {
        return item(interp, seq, i);
    }
    getitem_value(interp, seq.clone(), index.clone())
}

/// `seq[index] = value`.
pub(super) fn set_item(
    interp: &mut Interpreter,
    seq: &Value,
    index: i64,
    value: Value,
) -> Result<()> {
    let len = seq.list_len();
    if let Some(len) = len {
        let idx = if index < 0 { index + len as i64 } else { index };
        if let Ok(idx) = usize::try_from(idx)
            && idx < len
        {
            seq.list_with_mut(|items| items[idx] = value);
            return Ok(());
        }
    }
    setitem_value(interp, seq.clone(), Value::int(index), value)
}

/// `seq[lo:hi]` as a vector of items.
pub(super) fn slice_items(
    interp: &mut Interpreter,
    seq: &Value,
    lo: &Value,
    hi: &Value,
) -> Result<Vec<Value>> {
    if let (Some(lo), Some(hi)) = (small_int(lo), small_int(hi))
        && lo >= 0
        && hi >= 0
    {
        let pick = |items: &[Value]| {
            let lo = (lo as usize).min(items.len());
            let hi = (hi as usize).min(items.len()).max(lo);
            items[lo..hi].to_vec()
        };
        if let Some(found) = seq.list_with(|items| pick(items)) {
            return Ok(found);
        }
        if let Some(items) = seq.as_tuple() {
            return Ok(pick(items));
        }
    }
    let sliced = getitem_value(
        interp,
        seq.clone(),
        make_slice_value(Some(lo.clone()), Some(hi.clone()), None),
    )?;
    collect(interp, &sliced)
}

/// `list(value)`.
pub(super) fn collect(interp: &mut Interpreter, value: &Value) -> Result<Vec<Value>> {
    if let Some(items) = value.list_with(Vec::clone) {
        return Ok(items);
    }
    if let Some(items) = value.as_tuple() {
        return Ok(items.to_vec());
    }
    interp.collect_iterable(value)
}

/// The items of a `tuple` (or `tuple` subclass such as `Match`).
pub(super) fn tuple_items(value: &Value) -> Option<Vec<Value>> {
    if let Some(items) = value.as_tuple() {
        return Some(items.to_vec());
    }
    builtin_data_backing(value).and_then(|backing| backing.as_tuple().map(<[Value]>::to_vec))
}

fn unpack_error(expected: usize, got: usize) -> PyError {
    if got < expected {
        value_error(format!(
            "not enough values to unpack (expected {expected}, got {got})"
        ))
    } else {
        value_error(format!("too many values to unpack (expected {expected})"))
    }
}

/// `x0, x1, ... = value` for exactly `N` targets.
pub(super) fn unpack<const N: usize>(
    interp: &mut Interpreter,
    value: &Value,
) -> Result<[Value; N]> {
    let items = match tuple_items(value) {
        Some(items) => items,
        None => {
            if value.list_len().is_none() && !is_iterable_hint(value) {
                return Err(type_error(format!(
                    "cannot unpack non-iterable {} object",
                    type_name(value)
                )));
            }
            collect(interp, value)?
        }
    };
    let got = items.len();
    <[Value; N]>::try_from(items).map_err(|_| unpack_error(N, got))
}

fn is_iterable_hint(value: &Value) -> bool {
    !matches!(
        value.kind(),
        ValueKind::None | ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::Float(_)
    )
}

/// `x0, x1, ... = value` where every target must be an `int`.
pub(super) fn unpack_ints<const N: usize>(
    interp: &mut Interpreter,
    value: &Value,
) -> Result<[i64; N]> {
    let items = unpack::<N>(interp, value)?;
    let mut out = [0_i64; N];
    for (slot, item) in out.iter_mut().zip(items.iter()) {
        *slot = index_i64(interp, item)?;
    }
    Ok(out)
}

/// A lazily stepped Python iterator.
pub(super) struct PyIter(Value);

impl PyIter {
    /// `iter(value)`.
    pub(super) fn new(interp: &mut Interpreter, value: &Value) -> Result<Self> {
        Ok(Self(make_iterator(interp, value)?))
    }

    /// `next(it)`, `None` at exhaustion.
    pub(super) fn next(&self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match interp.call_next(&self.0, None) {
            Ok(value) => Ok(Some(value)),
            Err(err) if is_stop_iteration_error(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

// --- exceptions ---------------------------------------------------------------------

/// Run `f`; an error accepted by `swallow` is handed back as `Ok(Err(err))`
/// after the traceback frames recorded while it unwound are dropped (the
/// swallowed exception is CPython's `except` clause).
pub(super) fn try_swallow<T>(
    f: impl FnOnce() -> Result<T>,
    swallow: impl FnOnce(&PyError) -> bool,
) -> Result<std::result::Result<T, PyError>> {
    let saved = pyrust_core::clone_captured_error_frames();
    match f() {
        Ok(value) => Ok(Ok(value)),
        Err(err) if swallow(&err) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(Err(err))
        }
        Err(err) => Err(err),
    }
}

/// A new instance of the builtin exception class `name`.
pub(super) fn builtin_exception(
    interp: &mut Interpreter,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let class = crate::interpreter::lookup_exc_class(name)
        .ok_or_else(|| PyError::runtime(format!("difflib: missing builtin {name}")))?;
    call(interp, Value::py_class(class), args)
}

/// `raise exc from cause` while handling `context` (`cause` is `None` for
/// `raise ... from None`).
pub(super) fn chain_exception(
    interp: &mut Interpreter,
    exc: &Value,
    context: Value,
    cause: Value,
) -> Result<()> {
    if let Some(outer) = interp.active_exception.clone()
        && !outer.is_identical_to(&context)
        && interp.get_attr(&context, "__context__")?.is_none()
    {
        interp.assign_attr(context.clone(), "__context__", outer)?;
    }
    interp.assign_attr(exc.clone(), "__context__", context)?;
    interp.assign_attr(exc.clone(), "__cause__", cause)?;
    interp.assign_attr(exc.clone(), "__suppress_context__", Value::bool_(true))
}

// --- lazy generators ------------------------------------------------------------------

/// A native generator body: `step` produces the next value, `None` at the end.
pub(super) trait GenBody: 'static {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>>;
}

/// The state of a native generator: the body while suspended (`None` while
/// it runs), and whether it has started and finished.
struct GenSlot {
    body: Option<Box<dyn GenBody>>,
    started: bool,
    done: bool,
}

type StateRc = Rc<RefCell<Box<dyn std::any::Any>>>;

fn slot_error() -> PyError {
    PyError::runtime("internal: difflib generator state".to_string())
}

fn advance(interp: &mut Interpreter, state_rc: &StateRc) -> Result<Option<Value>> {
    let body = {
        let mut state = state_rc.borrow_mut();
        let slot = state.downcast_mut::<GenSlot>().ok_or_else(slot_error)?;
        if slot.done {
            return Ok(None);
        }
        slot.started = true;
        slot.body.take()
    };
    let Some(mut body) = body else {
        return Err(value_error("generator already executing"));
    };
    let result = body.step(interp);
    let mut state = state_rc.borrow_mut();
    if let Some(slot) = state.downcast_mut::<GenSlot>() {
        if matches!(result, Ok(Some(_))) {
            slot.body = Some(body);
        } else {
            // An exhausted generator and one that raised are both finished.
            slot.done = true;
        }
    }
    result
}

/// Finish the generator for `throw()` / `close()`: none of the source's
/// generators catch an exception at a `yield`, so the injected exception
/// (or `GeneratorExit`) simply ends them.
fn finish(state_rc: &StateRc) -> Result<()> {
    let mut state = state_rc.borrow_mut();
    let slot = state.downcast_mut::<GenSlot>().ok_or_else(slot_error)?;
    if slot.body.is_none() && !slot.done {
        return Err(value_error("generator already executing"));
    }
    slot.body = None;
    slot.done = true;
    Ok(())
}

/// `send()` / `throw()` / `close()` of a native generator.
fn generator_op(
    interp: &mut Interpreter,
    state_rc: &StateRc,
    op: crate::interpreter::ProviderGenOp,
) -> Result<Option<Value>> {
    use crate::interpreter::ProviderGenOp;
    match op {
        ProviderGenOp::Send(value) => {
            let fresh = state_rc
                .borrow()
                .downcast_ref::<GenSlot>()
                .is_some_and(|slot| !slot.started && !slot.done);
            if fresh && !value.is_none() {
                return Err(type_error(
                    "can't send non-None value to a just-started generator",
                ));
            }
            advance(interp, state_rc)
        }
        ProviderGenOp::Throw(err) => {
            finish(state_rc)?;
            Err(err)
        }
        ProviderGenOp::Close => {
            finish(state_rc)?;
            Ok(None)
        }
    }
}

/// A lazy Python `generator` object running `body`.
pub(super) fn generator(body: impl GenBody) -> Value {
    let slot = GenSlot {
        body: Some(Box::new(body)),
        started: false,
        done: false,
    };
    Value::generator(Box::new(
        crate::interpreter::ProviderIterator::new(
            Box::new(slot),
            advance,
            "generator",
            "generator",
            None,
        )
        .with_generator_protocol(generator_op),
    ))
}
