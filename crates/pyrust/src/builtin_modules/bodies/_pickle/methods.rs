//! The methods, attributes and module functions of `_pickle`: argument
//! handling (`_pickle.c.h`), object state, and the glue that runs a
//! [`Dumper`] or [`Loader`].

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::args::{Clinic, bind, no_args};
use super::pickler::{
    DumpConfig, Dumper, Memo, PicklerHandle, PicklerState, resolve_buffer_callback,
    resolve_protocol,
};
use super::support::{
    ClassRc, as_c_long, classes, instance_class, int_value, is_callable, is_dict_like,
    is_instance_of, iterate, lookup_attr, pickling_error, tp_name, tuple_items, type_error,
    unpickling_error,
};
use super::unpickler::{
    Input, LoadConfig, Loader, UnpicklerHandle, UnpicklerMemo, UnpicklerState, find_class_impl,
};

// ── Shared helpers ──────────────────────────────────────────────────────────

/// A clinic `bool` argument (`PyObject_IsTrue`), `default` when omitted.
fn flag(interp: &mut Interpreter, value: Option<Value>, default: bool) -> Result<bool> {
    match value {
        None => Ok(default),
        Some(value) => interp.truthy_value(&value),
    }
}

/// A clinic `str` argument (`encoding` / `errors`).
fn str_arg(fname: &str, name: &str, value: Option<Value>, default: &str) -> Result<String> {
    match value {
        None => Ok(default.to_string()),
        Some(value) => match value.as_str() {
            Some(text) => {
                if text.contains('\0') {
                    return Err(PyError::named("ValueError", "embedded null character"));
                }
                Ok(text.to_string())
            }
            None => Err(type_error(format!(
                "{fname}() argument '{name}' must be str, not {}",
                crate::interpreter::value_type_name_str(&value)
            ))),
        },
    }
}

fn new_instance(class: &ClassRc) -> Value {
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs: InstanceAttrs::new(),
    })))
}

/// Whether the instance's class is exactly `class` (no Python subclass).
fn is_exact(this: &Value, class: &Option<ClassRc>) -> bool {
    match (instance_class(this), class) {
        (Some(own), Some(class)) => Rc::ptr_eq(&own, class),
        _ => false,
    }
}

fn descriptor_error(name: &str, owner: &str, this: &Value) -> PyError {
    type_error(format!(
        "descriptor '{name}' for '{owner}' objects doesn't apply to a '{}' object",
        crate::interpreter::value_type_name_str(this)
    ))
}

fn no_attribute(this: &Value, name: &str) -> PyError {
    PyError::named(
        "AttributeError",
        format!("'{}' object has no attribute '{name}'", tp_name(this)),
    )
}

// ── Pickler ─────────────────────────────────────────────────────────────────

/// The state of a `Pickler` (created empty for an instance whose
/// `__init__` never ran, as `tp_new` does).
fn pickler_state(this: &Value, name: &str) -> Result<Rc<RefCell<PicklerState>>> {
    if let Some(state) = try_with_native_state::<PicklerHandle, _>(this, |h| Rc::clone(&h.0)) {
        return Ok(state);
    }
    if !is_instance_of(this, &classes().pickler) {
        return Err(descriptor_error(name, "_pickle.Pickler", this));
    }
    let state = Rc::new(RefCell::new(PicklerState::default()));
    set_native_state(this, PicklerHandle(Rc::clone(&state)))?;
    Ok(state)
}

const PICKLER_INIT: Clinic = Clinic {
    fname: "Pickler",
    params: &["file", "protocol", "fix_imports", "buffer_callback"],
    posonly: 0,
    minpos: 1,
    maxpos: 4,
};

/// `Pickler.__init__(file, protocol=None, fix_imports=True,
/// buffer_callback=None)`.
pub(crate) fn pickler_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((this, rest)) = args.split_first() else {
        return Err(type_error(
            "descriptor '__init__' of '_pickle.Pickler' object needs an argument",
        ));
    };
    let this = &this.value;
    let mut slots = bind(&PICKLER_INIT, rest)?;
    let state = pickler_state(this, "__init__")?;
    let file = slots[0].take().unwrap_or_else(Value::none);
    let fix_imports = flag(interp, slots[2].take(), true)?;
    let (proto, fix_imports) = resolve_protocol(interp, slots[1].as_ref(), fix_imports)?;
    let Some(write) = lookup_attr(interp, &file, "write")? else {
        return Err(type_error("file must have a 'write' attribute"));
    };
    let buffer_callback = resolve_buffer_callback(proto, slots[3].take())?;
    let mut st = state.borrow_mut();
    st.proto = proto;
    st.bin = i64::from(proto > 0);
    st.fix_imports = fix_imports;
    st.write = Some(write);
    st.buffer_callback = buffer_callback;
    st.memo = Memo::default();
    st.fast = 0;
    Ok(Value::none())
}

/// Run one `dump()` of `obj` with `cfg` over `memo`, returning the memo.
fn run_dump(
    interp: &mut Interpreter,
    cfg: DumpConfig,
    memo: Memo,
    obj: &Value,
) -> (Result<Vec<u8>>, Memo) {
    let mut dumper = Dumper::new(cfg, memo);
    let result = dumper.dump(interp, obj).map(|()| dumper.take_output());
    (result, std::mem::take(&mut dumper.memo))
}

/// `Pickler.dump(obj)`.
pub(crate) fn pickler_dump(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "dump",
        params: &["obj"],
        posonly: 1,
        minpos: 1,
        maxpos: 1,
    };
    let Some((this, rest)) = args.split_first() else {
        return Err(type_error(
            "unbound method Pickler.dump() needs an argument",
        ));
    };
    let this = &this.value;
    let state = pickler_state(this, "dump")?;
    let obj = bind(&SIG, rest)?[0].take().unwrap_or_else(Value::none);
    let obj = &obj;
    let Some(write) = state.borrow().write.clone() else {
        return Err(pickling_error(format!(
            "Pickler.__init__() was not called by {}.__init__()",
            tp_name(this)
        )));
    };
    let (pers_func, reducer_override, dispatch_table) = if is_exact(this, &classes().pickler) {
        let st = state.borrow();
        (st.pers_func.clone(), None, st.dispatch_table.clone())
    } else {
        (
            lookup_attr(interp, this, "persistent_id")?,
            lookup_attr(interp, this, "reducer_override")?,
            lookup_attr(interp, this, "dispatch_table")?,
        )
    };
    let (cfg, memo) = {
        let mut st = state.borrow_mut();
        let cfg = DumpConfig {
            proto: st.proto,
            bin: st.bin != 0,
            fast: st.fast != 0,
            fix_imports: st.fix_imports,
            write: Some(write.clone()),
            buffer_callback: st.buffer_callback.clone(),
            pers_func,
            reducer_override,
            dispatch_table,
        };
        (cfg, std::mem::take(&mut st.memo))
    };
    let mut dumper = Dumper::new(cfg, memo);
    let result = dumper
        .dump(interp, obj)
        .and_then(|()| dumper.flush_to_file(interp));
    state.borrow_mut().memo = std::mem::take(&mut dumper.memo);
    result?;
    Ok(Value::none())
}

/// `Pickler.clear_memo()`.
pub(crate) fn pickler_clear_memo(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = no_args(args, "Pickler.clear_memo")?;
    let state = pickler_state(this, "clear_memo")?;
    state.borrow_mut().memo.clear();
    Ok(Value::none())
}

/// `Pickler.memo` (a `PicklerMemoProxy`).
pub(crate) fn pickler_get_memo(this: &Value) -> Result<Value> {
    let state = pickler_state(this, "memo")?;
    let class = classes()
        .pickler_memo_proxy
        .ok_or_else(|| PyError::runtime("_pickle: missing PicklerMemoProxy".into()))?;
    let proxy = new_instance(&class);
    set_native_state(&proxy, PicklerHandle(state))?;
    Ok(proxy)
}

/// `Pickler.memo = value`.
pub(crate) fn pickler_set_memo(
    interp: &mut Interpreter,
    this: &Value,
    value: &Value,
) -> Result<()> {
    let state = pickler_state(this, "memo")?;
    let new_memo = if let Some(other) = memo_proxy_pickler(value) {
        other.borrow().memo.copy()
    } else if matches!(value.kind(), ValueKind::Dict(_)) || is_dict_like(value) {
        let mut memo = Memo::default();
        for (_, entry) in super::support::dict_pairs(&dict_backing(value)) {
            let Some(pair) = tuple_items(&entry).filter(|p| p.len() == 2) else {
                return Err(type_error("'memo' values must be 2-item tuples"));
            };
            let idx = super::support::as_ssize(interp, &pair[0])?;
            memo.set(pair[1].clone(), idx);
        }
        memo
    } else {
        return Err(type_error(format!(
            "'memo' attribute must be a PicklerMemoProxy object or dict, not {}",
            tp_name(value)
        )));
    };
    state.borrow_mut().memo = new_memo;
    Ok(())
}

fn dict_backing(value: &Value) -> Value {
    if matches!(value.kind(), ValueKind::Dict(_)) {
        return value.clone();
    }
    crate::interpreter::builtin_data_backing(value).unwrap_or_else(|| value.clone())
}

fn memo_proxy_pickler(value: &Value) -> Option<Rc<RefCell<PicklerState>>> {
    if !is_exact(value, &classes().pickler_memo_proxy) {
        return None;
    }
    try_with_native_state::<PicklerHandle, _>(value, |h| Rc::clone(&h.0))
}

/// `Pickler.persistent_id` (getter).
pub(crate) fn pickler_get_persid(this: &Value) -> Result<Value> {
    let state = pickler_state(this, "persistent_id")?;
    let pers_func = state.borrow().pers_func.clone();
    pers_func.ok_or_else(|| PyError::named("AttributeError", "persistent_id"))
}

/// `Pickler.persistent_id = value`.
pub(crate) fn pickler_set_persid(
    interp: &mut Interpreter,
    this: &Value,
    value: &Value,
) -> Result<()> {
    let state = pickler_state(this, "persistent_id")?;
    if !is_callable(interp, value)? {
        return Err(type_error(
            "persistent_id must be a callable taking one argument",
        ));
    }
    state.borrow_mut().pers_func = Some(value.clone());
    Ok(())
}

/// `Pickler.dispatch_table` (getter).
pub(crate) fn pickler_get_dispatch_table(this: &Value) -> Result<Value> {
    let state = pickler_state(this, "dispatch_table")?;
    let table = state.borrow().dispatch_table.clone();
    table.ok_or_else(|| no_attribute(this, "dispatch_table"))
}

/// `Pickler.dispatch_table = value`.
pub(crate) fn pickler_set_dispatch_table(this: &Value, value: &Value) -> Result<()> {
    let state = pickler_state(this, "dispatch_table")?;
    state.borrow_mut().dispatch_table = Some(value.clone());
    Ok(())
}

/// A C `int` member value.
fn int_member(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let n = as_c_long(interp, value)?;
    if i32::try_from(n).is_err() {
        return Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C int",
        ));
    }
    Ok(n)
}

/// `Pickler.bin` / `Pickler.fast` (getters).
pub(crate) fn pickler_get_int(this: &Value, name: &str) -> Result<Value> {
    let state = pickler_state(this, name)?;
    let st = state.borrow();
    Ok(Value::int(if name == "bin" { st.bin } else { st.fast }))
}

/// `Pickler.bin = n` / `Pickler.fast = n`.
pub(crate) fn pickler_set_int(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    value: &Value,
) -> Result<()> {
    let state = pickler_state(this, name)?;
    let n = int_member(interp, value)?;
    let mut st = state.borrow_mut();
    if name == "bin" {
        st.bin = n;
    } else {
        st.fast = n;
    }
    Ok(())
}

// ── PicklerMemoProxy ────────────────────────────────────────────────────────

fn pickler_proxy_state(this: &Value, name: &str) -> Result<Rc<RefCell<PicklerState>>> {
    try_with_native_state::<PicklerHandle, _>(this, |h| Rc::clone(&h.0))
        .ok_or_else(|| descriptor_error(name, "_pickle.PicklerMemoProxy", this))
}

/// `PicklerMemoProxy.copy()`: `{id(obj): (index, obj)}`.
pub(crate) fn pickler_memo_copy(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = no_args(args, "PicklerMemoProxy.copy")?;
    let state = pickler_proxy_state(this, "copy")?;
    let entries = state.borrow().memo.snapshot();
    let dict = Value::dict(crate::value::PyDict::default());
    for (id, idx, obj) in entries {
        interp.dict_set_value(
            &dict,
            Value::int(id),
            Value::tuple(vec![Value::int(idx), obj]),
        )?;
    }
    Ok(dict)
}

/// `PicklerMemoProxy.clear()`.
pub(crate) fn pickler_memo_clear(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = no_args(args, "PicklerMemoProxy.clear")?;
    let state = pickler_proxy_state(this, "clear")?;
    state.borrow_mut().memo.clear();
    Ok(Value::none())
}

/// `PicklerMemoProxy.__reduce__()`: `(dict, (self.copy(),))`.
pub(crate) fn memo_reduce(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    unpickler: bool,
) -> Result<Value> {
    let copy = if unpickler {
        unpickler_memo_copy(interp, args)?
    } else {
        pickler_memo_copy(interp, args)?
    };
    let dict = super::support::builtin(interp, "dict")?;
    Ok(Value::tuple(vec![dict, Value::tuple(vec![copy])]))
}

// ── Unpickler ───────────────────────────────────────────────────────────────

fn unpickler_state(this: &Value, name: &str) -> Result<Rc<RefCell<UnpicklerState>>> {
    if let Some(state) = try_with_native_state::<UnpicklerHandle, _>(this, |h| Rc::clone(&h.0)) {
        return Ok(state);
    }
    if !is_instance_of(this, &classes().unpickler) {
        return Err(descriptor_error(name, "_pickle.Unpickler", this));
    }
    let state = Rc::new(RefCell::new(UnpicklerState {
        encoding: "ASCII".to_string(),
        errors: "strict".to_string(),
        ..UnpicklerState::default()
    }));
    set_native_state(this, UnpicklerHandle(Rc::clone(&state)))?;
    Ok(state)
}

const UNPICKLER_INIT: Clinic = Clinic {
    fname: "Unpickler",
    params: &["file", "fix_imports", "encoding", "errors", "buffers"],
    posonly: 0,
    minpos: 1,
    maxpos: 1,
};

/// `_Unpickler_SetInputStream`: the file's `read` and `readline`.
fn input_stream(interp: &mut Interpreter, file: &Value) -> Result<(Value, Value)> {
    let read = lookup_attr(interp, file, "read")?;
    let readline = lookup_attr(interp, file, "readline")?;
    match (read, readline) {
        (Some(read), Some(readline)) => Ok((read, readline)),
        _ => Err(type_error(
            "file must have 'read' and 'readline' attributes",
        )),
    }
}

/// `_Unpickler_SetBuffers`.
fn buffers_iter(interp: &mut Interpreter, buffers: Option<Value>) -> Result<Option<Value>> {
    match buffers {
        None => Ok(None),
        Some(value) if value.is_none() => Ok(None),
        Some(value) => Ok(Some(iterate(interp, &value)?)),
    }
}

/// `Unpickler.__init__(file, *, fix_imports=True, encoding='ASCII',
/// errors='strict', buffers=())`.
pub(crate) fn unpickler_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((this, rest)) = args.split_first() else {
        return Err(type_error(
            "descriptor '__init__' of '_pickle.Unpickler' object needs an argument",
        ));
    };
    let this = &this.value;
    let mut slots = bind(&UNPICKLER_INIT, rest)?;
    let state = unpickler_state(this, "__init__")?;
    let fix_imports = flag(interp, slots[1].take(), true)?;
    let encoding = str_arg("Unpickler", "encoding", slots[2].take(), "ASCII")?;
    let errors = str_arg("Unpickler", "errors", slots[3].take(), "strict")?;
    let file = slots[0].take().unwrap_or_else(Value::none);
    let (read, readline) = input_stream(interp, &file)?;
    let buffers = buffers_iter(interp, slots[4].take())?;
    let mut st = state.borrow_mut();
    st.read = Some(read);
    st.readline = Some(readline);
    st.encoding = encoding;
    st.errors = errors;
    st.buffers = buffers;
    st.fix_imports = fix_imports;
    st.memo = UnpicklerMemo::default();
    st.proto = 0;
    Ok(Value::none())
}

/// Whether `this`'s `find_class` is still `Unpickler.find_class`.
fn uses_native_find_class(this: &Value) -> bool {
    let (Some(own), Some(base)) = (instance_class(this), classes().unpickler) else {
        return false;
    };
    if this
        .as_py_instance_rc()
        .is_some_and(|inst| inst.borrow().attrs.get("find_class").is_some())
    {
        return false;
    }
    match (
        crate::interpreter::lookup_class_attr(&own, "find_class"),
        crate::interpreter::lookup_class_attr(&base, "find_class"),
    ) {
        (Some(own), Some(base)) => own.is_identical_to(&base),
        _ => false,
    }
}

/// `Unpickler.load()`.
pub(crate) fn unpickler_load(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((this, rest)) = args.split_first() else {
        return Err(type_error(
            "unbound method Unpickler.load() needs an argument",
        ));
    };
    let this = &this.value;
    let state = unpickler_state(this, "load")?;
    if !rest.is_empty() {
        return Err(type_error("load() takes no arguments"));
    }
    let (read, readline) = {
        let st = state.borrow();
        (st.read.clone(), st.readline.clone())
    };
    let (Some(read), Some(readline)) = (read, readline) else {
        return Err(unpickling_error(format!(
            "Unpickler.__init__() was not called by {}.__init__()",
            tp_name(this)
        )));
    };
    let (find_class, pers_func) = if is_exact(this, &classes().unpickler) {
        (None, state.borrow().pers_func.clone())
    } else {
        let find_class = if uses_native_find_class(this) {
            None
        } else {
            Some(interp.get_attr(this, "find_class")?)
        };
        (find_class, lookup_attr(interp, this, "persistent_load")?)
    };
    let (buf, pos) = {
        let mut st = state.borrow_mut();
        (std::mem::take(&mut st.input_buf), st.input_pos)
    };
    let input = Input::File {
        read,
        readline,
        buf,
        pos,
    };
    let cfg = LoadConfig {
        state: Rc::clone(&state),
        find_class,
        pers_func,
    };
    let mut loader = Loader::new(cfg, input);
    let result = loader.load(interp);
    if let Input::File { buf, pos, .. } = loader.into_input() {
        let mut st = state.borrow_mut();
        st.input_buf = buf;
        st.input_pos = pos;
    }
    result
}

/// `Unpickler.find_class(module_name, global_name, /)`.
pub(crate) fn unpickler_find_class(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "find_class",
        params: &["module_name", "global_name"],
        posonly: 2,
        minpos: 2,
        maxpos: 2,
    };
    let Some((this, rest)) = args.split_first() else {
        return Err(type_error(
            "unbound method Unpickler.find_class() needs an argument",
        ));
    };
    let this = &this.value;
    let mut slots = bind(&SIG, rest)?;
    let state = unpickler_state(this, "find_class")?;
    let (proto, fix_imports) = {
        let st = state.borrow();
        (st.proto, st.fix_imports)
    };
    find_class_impl(
        interp,
        proto,
        fix_imports,
        slots[0].take().unwrap_or_else(Value::none),
        slots[1].take().unwrap_or_else(Value::none),
    )
}

/// `Unpickler.memo` (an `UnpicklerMemoProxy`).
pub(crate) fn unpickler_get_memo(this: &Value) -> Result<Value> {
    let state = unpickler_state(this, "memo")?;
    let class = classes()
        .unpickler_memo_proxy
        .ok_or_else(|| PyError::runtime("_pickle: missing UnpicklerMemoProxy".into()))?;
    let proxy = new_instance(&class);
    set_native_state(&proxy, UnpicklerHandle(state))?;
    Ok(proxy)
}

/// `Unpickler.memo = value`.
pub(crate) fn unpickler_set_memo(
    interp: &mut Interpreter,
    this: &Value,
    value: &Value,
) -> Result<()> {
    let state = unpickler_state(this, "memo")?;
    let proxy_state = if is_exact(value, &classes().unpickler_memo_proxy) {
        try_with_native_state::<UnpicklerHandle, _>(value, |h| Rc::clone(&h.0))
    } else {
        None
    };
    // `Unpickler_set_memo` (3.12): a proxy's array is copied; a dict's
    // entries are stored into the current array, which is then discarded for
    // a fresh empty one.  Either way `memo_len` keeps its value.
    let new_memo = if let Some(other) = proxy_state {
        let copied = other.borrow().memo.clone();
        let len = state.borrow().memo.len();
        copied.with_len(len)
    } else if is_dict_like(value) {
        for (key, entry) in super::support::dict_pairs(&dict_backing(value)) {
            if int_value(&key).is_none() {
                return Err(type_error("memo key must be integers"));
            }
            let idx = super::support::as_ssize(interp, &key)?;
            let Ok(idx) = usize::try_from(idx) else {
                return Err(PyError::named(
                    "ValueError",
                    "memo key must be positive integers.",
                ));
            };
            state.borrow_mut().memo.put(idx, entry);
        }
        let len = state.borrow().memo.len();
        UnpicklerMemo::default().with_len(len)
    } else {
        return Err(type_error(format!(
            "'memo' attribute must be an UnpicklerMemoProxy object or dict, not {}",
            tp_name(value)
        )));
    };
    state.borrow_mut().memo = new_memo;
    Ok(())
}

/// `Unpickler.persistent_load` (getter).
pub(crate) fn unpickler_get_persload(this: &Value) -> Result<Value> {
    let state = unpickler_state(this, "persistent_load")?;
    let pers_func = state.borrow().pers_func.clone();
    pers_func.ok_or_else(|| PyError::named("AttributeError", "persistent_load"))
}

/// `Unpickler.persistent_load = value`.
pub(crate) fn unpickler_set_persload(
    interp: &mut Interpreter,
    this: &Value,
    value: &Value,
) -> Result<()> {
    let state = unpickler_state(this, "persistent_load")?;
    if !is_callable(interp, value)? {
        return Err(type_error(
            "persistent_load must be a callable taking one argument",
        ));
    }
    state.borrow_mut().pers_func = Some(value.clone());
    Ok(())
}

// ── UnpicklerMemoProxy ──────────────────────────────────────────────────────

fn unpickler_proxy_state(this: &Value, name: &str) -> Result<Rc<RefCell<UnpicklerState>>> {
    try_with_native_state::<UnpicklerHandle, _>(this, |h| Rc::clone(&h.0))
        .ok_or_else(|| descriptor_error(name, "_pickle.UnpicklerMemoProxy", this))
}

/// `UnpicklerMemoProxy.copy()`: `{index: obj}`.
pub(crate) fn unpickler_memo_copy(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = no_args(args, "UnpicklerMemoProxy.copy")?;
    let state = unpickler_proxy_state(this, "copy")?;
    let entries = state.borrow().memo.entries();
    let dict = Value::dict(crate::value::PyDict::default());
    for (idx, obj) in entries {
        interp.dict_set_value(&dict, Value::int(idx as i64), obj)?;
    }
    Ok(dict)
}

/// `UnpicklerMemoProxy.clear()`.
pub(crate) fn unpickler_memo_clear(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = no_args(args, "UnpicklerMemoProxy.clear")?;
    let state = unpickler_proxy_state(this, "clear")?;
    state.borrow_mut().memo.clear();
    Ok(Value::none())
}

// ── Module functions ────────────────────────────────────────────────────────

const DUMP: Clinic = Clinic {
    fname: "dump",
    params: &["obj", "file", "protocol", "fix_imports", "buffer_callback"],
    posonly: 0,
    minpos: 2,
    maxpos: 3,
};

const DUMPS: Clinic = Clinic {
    fname: "dumps",
    params: &["obj", "protocol", "fix_imports", "buffer_callback"],
    posonly: 0,
    minpos: 1,
    maxpos: 2,
};

const LOAD: Clinic = Clinic {
    fname: "load",
    params: &["file", "fix_imports", "encoding", "errors", "buffers"],
    posonly: 0,
    minpos: 1,
    maxpos: 1,
};

const LOADS: Clinic = Clinic {
    fname: "loads",
    params: &["data", "fix_imports", "encoding", "errors", "buffers"],
    posonly: 1,
    minpos: 1,
    maxpos: 1,
};

/// A fresh pickler configuration (`_Pickler_New` + the setters).
fn module_dump_config(
    proto: i64,
    fix_imports: bool,
    write: Option<Value>,
    buffer_callback: Option<Value>,
) -> DumpConfig {
    DumpConfig {
        proto,
        bin: proto > 0,
        fast: false,
        fix_imports,
        write,
        buffer_callback,
        pers_func: None,
        reducer_override: None,
        dispatch_table: None,
    }
}

/// `pickle.dumps(obj, protocol=None, *, fix_imports=True,
/// buffer_callback=None)`.
pub(crate) fn dumps(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut slots = bind(&DUMPS, args)?;
    let obj = slots[0].take().unwrap_or_else(Value::none);
    let fix_imports = flag(interp, slots[2].take(), true)?;
    let (proto, fix_imports) = resolve_protocol(interp, slots[1].as_ref(), fix_imports)?;
    let buffer_callback = resolve_buffer_callback(proto, slots[3].take())?;
    let cfg = module_dump_config(proto, fix_imports, None, buffer_callback);
    let (result, _) = run_dump(interp, cfg, Memo::default(), &obj);
    Ok(Value::bytes(result?))
}

/// `pickle.dump(obj, file, protocol=None, *, fix_imports=True,
/// buffer_callback=None)`.
pub(crate) fn dump(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut slots = bind(&DUMP, args)?;
    let obj = slots[0].take().unwrap_or_else(Value::none);
    let file = slots[1].take().unwrap_or_else(Value::none);
    let fix_imports = flag(interp, slots[3].take(), true)?;
    let (proto, fix_imports) = resolve_protocol(interp, slots[2].as_ref(), fix_imports)?;
    let Some(write) = lookup_attr(interp, &file, "write")? else {
        return Err(type_error("file must have a 'write' attribute"));
    };
    let buffer_callback = resolve_buffer_callback(proto, slots[4].take())?;
    let cfg = module_dump_config(proto, fix_imports, Some(write), buffer_callback);
    let mut dumper = Dumper::new(cfg, Memo::default());
    dumper.dump(interp, &obj)?;
    dumper.flush_to_file(interp)?;
    Ok(Value::none())
}

/// A throwaway unpickler state for `load` / `loads`.
fn module_state(
    interp: &mut Interpreter,
    fname: &str,
    slots: &mut [Option<Value>],
) -> Result<Rc<RefCell<UnpicklerState>>> {
    let fix_imports = flag(interp, slots[1].take(), true)?;
    let encoding = str_arg(fname, "encoding", slots[2].take(), "ASCII")?;
    let errors = str_arg(fname, "errors", slots[3].take(), "strict")?;
    Ok(Rc::new(RefCell::new(UnpicklerState {
        encoding,
        errors,
        fix_imports,
        ..UnpicklerState::default()
    })))
}

/// `pickle.load(file, *, fix_imports=True, encoding='ASCII',
/// errors='strict', buffers=())`.
pub(crate) fn load(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut slots = bind(&LOAD, args)?;
    let file = slots[0].take().unwrap_or_else(Value::none);
    let (read, readline) = input_stream(interp, &file)?;
    let state = module_state(interp, "load", &mut slots)?;
    let buffers = buffers_iter(interp, slots[4].take())?;
    state.borrow_mut().buffers = buffers;
    let input = Input::File {
        read,
        readline,
        buf: Vec::new(),
        pos: 0,
    };
    let cfg = LoadConfig {
        state,
        find_class: None,
        pers_func: None,
    };
    Loader::new(cfg, input).load(interp)
}

/// `pickle.loads(data, /, *, fix_imports=True, encoding='ASCII',
/// errors='strict', buffers=())`.
pub(crate) fn loads(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut slots = bind(&LOADS, args)?;
    let data = slots[0].take().unwrap_or_else(Value::none);
    let data = match data.kind() {
        ValueKind::Bytes(bytes) => Rc::clone(bytes),
        _ => match super::buffer::buffer_parts(&data) {
            Some(parts) => {
                let (base, _) = parts?;
                super::buffer::exporter_bytes(interp, &base)?
            }
            None => Rc::new(bytes_like(interp, &data)?),
        },
    };
    let state = module_state(interp, "loads", &mut slots)?;
    let buffers = buffers_iter(interp, slots[4].take())?;
    state.borrow_mut().buffers = buffers;
    let cfg = LoadConfig {
        state,
        find_class: None,
        pers_func: None,
    };
    Loader::new(cfg, Input::Memory { data, pos: 0 }).load(interp)
}

/// The bytes of a bytes-like object (`PyObject_GetBuffer`).
fn bytes_like(interp: &mut Interpreter, data: &Value) -> Result<Vec<u8>> {
    if let Some(bytes) = pyrust_builtins::bytearray::as_bytearray_snapshot(data) {
        return Ok(bytes);
    }
    let not_bytes = || {
        type_error(format!(
            "a bytes-like object is required, not '{}'",
            crate::interpreter::value_type_name_str(data)
        ))
    };
    if data.is_str() {
        return Err(not_bytes());
    }
    match crate::builtin_modules::bz2::support::try_except(interp, "TypeError", |i| {
        super::buffer::memoryview(i, data)
    })? {
        Ok(view) => {
            let bytes = super::support::call_method(interp, &view, "tobytes", &[])?;
            match bytes.kind() {
                ValueKind::Bytes(bytes) => Ok(bytes.as_ref().clone()),
                _ => Err(not_bytes()),
            }
        }
        Err(_) => Err(not_bytes()),
    }
}
