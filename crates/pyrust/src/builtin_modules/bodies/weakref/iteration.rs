//! `_weakrefset._IterationGuard`, the containers' `_remove` callbacks, the
//! lazy generators behind `WeakSet.__iter__` and the mappings' `keys()` /
//! `values()` / `items()` / `itervaluerefs()`, and `_remove_dead_weakref`.
//!
//! As in CPython, an iteration registers an `_IterationGuard` in the
//! container's `_iterating` set from its first step until it finishes, and
//! removals of dead entries are deferred to `_pending_removals` meanwhile.
//! A generator dropped mid-iteration cannot run Python code from `Drop`, so
//! its guard's `__exit__` is queued and runs at the next `weakref`
//! container operation (CPython runs it from the generator's finaliser).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::args::{Sig, bind, exact_positional, receiver, type_error};
use super::reference::{deref, keyed_key, make_ref, with_ref};
use super::support::{
    attr, builtin, call, call_method, classes, isinstance, iter, list_append, new_instance, next,
    set_attr, truthy, try_except,
};
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderGenOp, ProviderIterator};
use crate::value::{Value, ValueKind};

/// Which weak container a `_remove` callback serves.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Container {
    Set,
    ValueDict,
    KeyDict,
}

// ---------------------------------------------------------------------------
// Deferred guard exits
// ---------------------------------------------------------------------------

// Thread-local justification:
// (a) Why `gil_local!`: a generator dropped mid-iteration owns an entered
//     `_IterationGuard` but `Drop` has no interpreter to run `__exit__` with;
//     the guard is parked here until the next container operation.
// (b) Multi-interpreter / multi-threaded impact: guards are `!Send` objects
//     of the interpreter that created them; the queue is GIL-scoped, so it is
//     drained by the same interpreter.
pyrust_core::gil_local! {
    static DEFERRED_EXITS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    static HAS_DEFERRED_EXITS: Cell<bool> = const { Cell::new(false) };
}

fn defer_exit(guard: Value) {
    let queued = DEFERRED_EXITS
        .try_with(|queue| queue.borrow_mut().push(guard))
        .is_ok();
    if queued {
        let _ = HAS_DEFERRED_EXITS.try_with(|flag| flag.set(true));
    }
}

/// Run the `__exit__` of every guard whose generator was dropped
/// mid-iteration (errors are ignored, as a generator finaliser's are).
#[inline]
pub(super) fn run_deferred_exits(interp: &mut Interpreter) {
    if HAS_DEFERRED_EXITS.with(Cell::get) {
        run_deferred_exits_slow(interp);
    }
}

#[cold]
#[inline(never)]
fn run_deferred_exits_slow(interp: &mut Interpreter) {
    loop {
        let guards = DEFERRED_EXITS.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
        HAS_DEFERRED_EXITS.with(|flag| flag.set(false));
        if guards.is_empty() {
            return;
        }
        for guard in guards {
            let _ = guard_exit_impl(interp, &guard);
        }
    }
}

// ---------------------------------------------------------------------------
// _IterationGuard
// ---------------------------------------------------------------------------

const GUARD_INIT: Sig = Sig {
    qualname: "_IterationGuard.__init__",
    params: &["self", "weakcontainer"],
    posonly: 0,
    defaults: 0,
    var_pos: false,
    var_kw: false,
};

const GUARD_ENTER: Sig = Sig {
    qualname: "_IterationGuard.__enter__",
    params: &["self"],
    posonly: 0,
    defaults: 0,
    var_pos: false,
    var_kw: false,
};

const GUARD_EXIT: Sig = Sig {
    qualname: "_IterationGuard.__exit__",
    params: &["self", "e", "t", "b"],
    posonly: 0,
    defaults: 0,
    var_pos: false,
    var_kw: false,
};

/// `wr()` — natively for a reference object.
pub(super) fn call_ref(interp: &mut Interpreter, wr: &Value) -> Result<Value> {
    if let Some(obj) = with_ref(wr, |s| s.referent()) {
        return Ok(obj.unwrap_or_else(Value::none));
    }
    call(interp, wr.clone(), &[])
}

/// `_IterationGuard.__init__(self, weakcontainer)`.
pub(super) fn guard_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&GUARD_INIT, args)?;
    let this = bound.req(0);
    let container = bound.req(1);
    // Don't create cycles.
    let wr = make_ref(interp, &container, &Value::none())?;
    set_attr(interp, &this, "weakcontainer", wr)?;
    Ok(Value::none())
}

fn guard_enter_impl(interp: &mut Interpreter, guard: &Value) -> Result<()> {
    let wr = attr(interp, guard, "weakcontainer")?;
    let container = call_ref(interp, &wr)?;
    if !container.is_none() {
        let iterating = attr(interp, &container, "_iterating")?;
        call_method(interp, &iterating, "add", std::slice::from_ref(guard))?;
    }
    Ok(())
}

fn guard_exit_impl(interp: &mut Interpreter, guard: &Value) -> Result<()> {
    let wr = attr(interp, guard, "weakcontainer")?;
    let container = call_ref(interp, &wr)?;
    if !container.is_none() {
        let iterating = attr(interp, &container, "_iterating")?;
        call_method(interp, &iterating, "remove", std::slice::from_ref(guard))?;
        if !truthy(interp, &iterating)? {
            call_method(interp, &container, "_commit_removals", &[])?;
        }
    }
    Ok(())
}

/// `_IterationGuard.__enter__(self)`.
pub(super) fn guard_enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&GUARD_ENTER, args)?.req(0);
    guard_enter_impl(interp, &this)?;
    Ok(this)
}

/// `_IterationGuard.__exit__(self, e, t, b)`.
pub(super) fn guard_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&GUARD_EXIT, args)?.req(0);
    guard_exit_impl(interp, &this)?;
    Ok(Value::none())
}

/// `with _IterationGuard(container):` — the entered guard.
fn enter_new_guard(interp: &mut Interpreter, container: &Value) -> Result<Value> {
    let guard = new_instance(&classes()?.guard);
    let wr = make_ref(interp, container, &Value::none())?;
    set_attr(interp, &guard, "weakcontainer", wr)?;
    guard_enter_impl(interp, &guard)?;
    Ok(guard)
}

/// `with _IterationGuard(container): body` — an exception raised by
/// `__exit__` replaces the body's.
pub(super) fn with_guard<T>(
    interp: &mut Interpreter,
    container: &Value,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<T> {
    let guard = enter_new_guard(interp, container)?;
    let result = body(interp);
    guard_exit_impl(interp, &guard)?;
    result
}

// ---------------------------------------------------------------------------
// The containers' `_remove` callbacks
// ---------------------------------------------------------------------------

/// The captured variables of a container's `_remove` closure.
pub(super) struct RemoverState {
    /// `selfref=ref(self)`.
    selfref: Value,
    kind: Container,
}

/// A new `_remove` callback for `container`.
pub(super) fn new_remover(
    interp: &mut Interpreter,
    container: &Value,
    kind: Container,
) -> Result<Value> {
    let selfref = make_ref(interp, container, &Value::none())?;
    let remover = new_instance(&classes()?.remover);
    set_native_state(&remover, RemoverState { selfref, kind })?;
    Ok(remover)
}

/// `_remove_dead_weakref(dct, key)`: delete `dct[key]` if it is a dead weak
/// reference; a missing key is fine.
pub(super) fn remove_dead_weakref(
    interp: &mut Interpreter,
    dct: &Value,
    key: &Value,
) -> Result<()> {
    let found = try_except("KeyError", || {
        crate::builtin_modules::operator::getitem_value(interp, dct.clone(), key.clone())
    })?;
    let Ok(value) = found else {
        return Ok(());
    };
    let Some(dead) = with_ref(&value, |s| s.referent().is_none()) else {
        return Err(type_error("not a weakref"));
    };
    if dead {
        let _ = try_except("KeyError", || super::support::delitem(interp, dct, key))?;
    }
    Ok(())
}

/// `_weakref._remove_dead_weakref(dct, key, /)`.
pub(super) fn remove_dead_weakref_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(
            "_remove_dead_weakref() takes no keyword arguments",
        ));
    }
    if args.len() != 2 {
        return Err(type_error(format!(
            "_remove_dead_weakref expected 2 arguments, got {}",
            args.len()
        )));
    }
    let dct = &args[0].value;
    let is_dict =
        matches!(dct.kind(), ValueKind::Dict(_)) || isinstance(interp, dct, builtin("dict"))?;
    if !is_dict {
        return Err(type_error(format!(
            "_remove_dead_weakref() argument 1 must be dict, not {}",
            pyrust_core::error_type_name(dct)
        )));
    }
    remove_dead_weakref(interp, dct, &args[1].value)?;
    Ok(Value::none())
}

/// `_remove(wr)`: forget the dead entry `wr`, or queue it while the
/// container is being iterated.
pub(super) fn remover_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    run_deferred_exits(interp);
    let (this, rest) = receiver(args, "__call__")?;
    let wr = exact_positional(rest, 1, "_remove")?.remove(0);
    let Some((selfref, kind)) =
        try_with_native_state::<RemoverState, _>(this, |s| (s.selfref.clone(), s.kind))
    else {
        return Err(type_error("weakref: _remove callback is not initialised"));
    };
    let container = deref(&selfref);
    if container.is_none() {
        return Ok(Value::none());
    }
    let iterating = attr(interp, &container, "_iterating")?;
    if truthy(interp, &iterating)? {
        let pending = attr(interp, &container, "_pending_removals")?;
        let item = match kind {
            Container::ValueDict => keyed_ref_key(interp, &wr)?,
            Container::Set | Container::KeyDict => wr,
        };
        list_append(interp, &pending, item)?;
        return Ok(Value::none());
    }
    let data = attr(interp, &container, "data")?;
    match kind {
        Container::Set => {
            call_method(interp, &data, "discard", &[wr])?;
        }
        Container::ValueDict => {
            let key = keyed_ref_key(interp, &wr)?;
            remove_dead_weakref(interp, &data, &key)?;
        }
        Container::KeyDict => {
            let _ = try_except("KeyError", || super::support::delitem(interp, &data, &wr))?;
        }
    }
    Ok(Value::none())
}

/// `wr.key`.
pub(super) fn keyed_ref_key(interp: &mut Interpreter, wr: &Value) -> Result<Value> {
    if let Ok(key) = keyed_key(wr) {
        return Ok(key);
    }
    interp.get_attr(wr, "key")
}

// ---------------------------------------------------------------------------
// Lazy generators
// ---------------------------------------------------------------------------

/// The generator functions of the weak containers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IterKind {
    /// `WeakSet.__iter__`.
    SetItems,
    /// `WeakValueDictionary.keys` / `__iter__`.
    ValueKeys,
    /// `WeakValueDictionary.items`.
    ValueItems,
    /// `WeakValueDictionary.values`.
    ValueValues,
    /// `WeakValueDictionary.itervaluerefs`.
    ValueRefs,
    /// `WeakKeyDictionary.keys` / `__iter__`.
    KeyKeys,
    /// `WeakKeyDictionary.items`.
    KeyItems,
    /// `WeakKeyDictionary.values`.
    KeyValues,
}

impl IterKind {
    fn commits_first(self) -> bool {
        matches!(
            self,
            IterKind::ValueKeys
                | IterKind::ValueItems
                | IterKind::ValueValues
                | IterKind::ValueRefs
        )
    }
}

enum Phase {
    /// Created, body not started.
    Fresh,
    /// Inside `with _IterationGuard(self):`, looping over `source`.
    Running { guard: Value, source: Value },
    /// Exhausted, closed or failed.
    Done,
}

struct WeakIter {
    kind: IterKind,
    container: Value,
    phase: Phase,
    executing: bool,
}

impl Drop for WeakIter {
    fn drop(&mut self) {
        if let Phase::Running { guard, .. } = std::mem::replace(&mut self.phase, Phase::Done) {
            defer_exit(guard);
        }
    }
}

type StateRc = Rc<RefCell<Box<dyn std::any::Any>>>;

fn state_error() -> PyError {
    PyError::runtime("internal: weakref generator state".to_string())
}

/// A lazy generator running `kind` over `container`.
pub(super) fn generator(kind: IterKind, container: Value) -> Value {
    let state = WeakIter {
        kind,
        container,
        phase: Phase::Fresh,
        executing: false,
    };
    Value::generator(Box::new(
        ProviderIterator::new(Box::new(state), advance, "generator", "generator", None)
            .with_generator_protocol(generator_op),
    ))
}

/// What one resumption needs, taken out of the state so no borrow is held
/// while Python code runs.
enum Step {
    Start(IterKind, Value),
    Resume(IterKind, Value),
    Finished,
}

fn begin(state_rc: &StateRc) -> Result<Step> {
    let mut state = state_rc.borrow_mut();
    let it = state.downcast_mut::<WeakIter>().ok_or_else(state_error)?;
    if it.executing {
        return Err(PyError::named(
            "ValueError",
            "generator already executing".to_string(),
        ));
    }
    let step = match &it.phase {
        Phase::Fresh => Step::Start(it.kind, it.container.clone()),
        Phase::Running { source, .. } => Step::Resume(it.kind, source.clone()),
        Phase::Done => Step::Finished,
    };
    if !matches!(step, Step::Finished) {
        it.executing = true;
    }
    Ok(step)
}

fn set_phase(state_rc: &StateRc, phase: Phase) -> Option<Phase> {
    let mut state = state_rc.borrow_mut();
    let it = state.downcast_mut::<WeakIter>()?;
    it.executing = false;
    Some(std::mem::replace(&mut it.phase, phase))
}

fn stop_executing(state_rc: &StateRc) {
    if let Some(it) = state_rc.borrow_mut().downcast_mut::<WeakIter>() {
        it.executing = false;
    }
}

/// Leave the `with` block: the generator is finished, `__exit__` runs.
fn finish(interp: &mut Interpreter, state_rc: &StateRc) -> Result<()> {
    if let Some(Phase::Running { guard, .. }) = set_phase(state_rc, Phase::Done) {
        guard_exit_impl(interp, &guard)?;
    }
    Ok(())
}

/// Start the body: commit pending removals (mappings only), enter the guard
/// and open the loop over `self.data`.
fn start(interp: &mut Interpreter, kind: IterKind, container: &Value) -> Result<(Value, Value)> {
    if kind.commits_first() {
        let pending = attr(interp, container, "_pending_removals")?;
        if truthy(interp, &pending)? {
            call_method(interp, container, "_commit_removals", &[])?;
        }
    }
    let guard = enter_new_guard(interp, container)?;
    let source = (|| {
        let data = attr(interp, container, "data")?;
        let view = match kind {
            IterKind::SetItems | IterKind::KeyKeys => data,
            IterKind::ValueKeys
            | IterKind::ValueItems
            | IterKind::KeyItems
            | IterKind::KeyValues => call_method(interp, &data, "items", &[])?,
            IterKind::ValueValues | IterKind::ValueRefs => {
                call_method(interp, &data, "values", &[])?
            }
        };
        iter(interp, &view)
    })();
    match source {
        Ok(source) => Ok((guard, source)),
        Err(err) => {
            guard_exit_impl(interp, &guard)?;
            Err(err)
        }
    }
}

fn pair(item: &Value) -> Result<(Value, Value)> {
    match item.as_tuple() {
        Some([a, b]) => Ok((a.clone(), b.clone())),
        _ => Err(type_error("cannot unpack weak container item")),
    }
}

/// One loop iteration: the value to yield for `item`, if any.
fn produce(interp: &mut Interpreter, kind: IterKind, item: Value) -> Result<Option<Value>> {
    Ok(match kind {
        IterKind::SetItems | IterKind::ValueValues | IterKind::KeyKeys => {
            let obj = call_ref(interp, &item)?;
            (!obj.is_none()).then_some(obj)
        }
        IterKind::ValueRefs => Some(item),
        IterKind::ValueKeys => {
            let (key, wr) = pair(&item)?;
            (!call_ref(interp, &wr)?.is_none()).then_some(key)
        }
        IterKind::ValueItems => {
            let (key, wr) = pair(&item)?;
            let obj = call_ref(interp, &wr)?;
            (!obj.is_none()).then(|| Value::tuple(vec![key, obj]))
        }
        IterKind::KeyItems => {
            let (wr, value) = pair(&item)?;
            let key = call_ref(interp, &wr)?;
            (!key.is_none()).then(|| Value::tuple(vec![key, value]))
        }
        IterKind::KeyValues => {
            let (wr, value) = pair(&item)?;
            (!call_ref(interp, &wr)?.is_none()).then_some(value)
        }
    })
}

fn advance(interp: &mut Interpreter, state_rc: &StateRc) -> Result<Option<Value>> {
    run_deferred_exits(interp);
    let (kind, source) = match begin(state_rc)? {
        Step::Finished => return Ok(None),
        Step::Start(kind, container) => match start(interp, kind, &container) {
            Ok((guard, source)) => {
                if let Some(it) = state_rc.borrow_mut().downcast_mut::<WeakIter>() {
                    it.phase = Phase::Running {
                        guard,
                        source: source.clone(),
                    };
                }
                (kind, source)
            }
            Err(err) => {
                set_phase(state_rc, Phase::Done);
                return Err(err);
            }
        },
        Step::Resume(kind, source) => (kind, source),
    };
    loop {
        let item = match next(interp, &source) {
            Ok(Some(item)) => item,
            Ok(None) => {
                finish(interp, state_rc)?;
                return Ok(None);
            }
            Err(err) => {
                finish(interp, state_rc)?;
                return Err(err);
            }
        };
        match produce(interp, kind, item) {
            Ok(Some(value)) => {
                stop_executing(state_rc);
                return Ok(Some(value));
            }
            Ok(None) => {}
            Err(err) => {
                finish(interp, state_rc)?;
                return Err(err);
            }
        }
    }
}

/// `send()` / `throw()` / `close()`.
fn generator_op(
    interp: &mut Interpreter,
    state_rc: &StateRc,
    op: ProviderGenOp,
) -> Result<Option<Value>> {
    match op {
        ProviderGenOp::Send(value) => {
            let fresh = state_rc
                .borrow()
                .downcast_ref::<WeakIter>()
                .is_some_and(|it| matches!(it.phase, Phase::Fresh));
            if fresh && !value.is_none() {
                return Err(type_error(
                    "can't send non-None value to a just-started generator",
                ));
            }
            advance(interp, state_rc)
        }
        ProviderGenOp::Throw(err) => {
            run_deferred_exits(interp);
            finish(interp, state_rc)?;
            Err(err)
        }
        ProviderGenOp::Close => {
            run_deferred_exits(interp);
            finish(interp, state_rc)?;
            Ok(None)
        }
    }
}

/// `self.data`'s entries as a snapshot (a list of `(key, value)` pairs for
/// the mappings), read without a guard.
pub(super) fn data_items(interp: &mut Interpreter, data: &Value) -> Result<Vec<(Value, Value)>> {
    let items = call_method(interp, data, "items", &[])?;
    let items = super::support::collect(interp, &items)?;
    items.iter().map(|item| unpack2(interp, item)).collect()
}

/// `a, b = item` for any two-item iterable.
fn unpack2(interp: &mut Interpreter, item: &Value) -> Result<(Value, Value)> {
    if let Some([a, b]) = item.as_tuple() {
        return Ok((a.clone(), b.clone()));
    }
    let parts = super::support::collect(interp, item)?;
    match <[Value; 2]>::try_from(parts) {
        Ok([a, b]) => Ok((a, b)),
        Err(parts) if parts.len() > 2 => Err(PyError::named(
            "ValueError",
            "too many values to unpack (expected 2)".to_string(),
        )),
        Err(parts) => Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected 2, got {})",
                parts.len()
            ),
        )),
    }
}
