//! `mock_open(mock=None, read_data='')` and its file-handle side effects.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator};
use crate::value::Value;

use super::functions::{Closure, OpenState, make_function};
use super::support::{
    Sig, bind, builtin, call, call_kws, call_method, cls_value, error_is, getattr, import_attr,
    set_global, setattr, split_args, state, to_str, try_except,
};

/// CPython 3.12.3's `file_spec`: `dir(_io.TextIOWrapper) | dir(_io.BytesIO)`.
const FILE_SPEC: &[&str] = &[
    "_CHUNK_SIZE",
    "__class__",
    "__del__",
    "__delattr__",
    "__dict__",
    "__dir__",
    "__doc__",
    "__enter__",
    "__eq__",
    "__exit__",
    "__format__",
    "__ge__",
    "__getattribute__",
    "__getstate__",
    "__gt__",
    "__hash__",
    "__init__",
    "__init_subclass__",
    "__iter__",
    "__le__",
    "__lt__",
    "__module__",
    "__ne__",
    "__new__",
    "__next__",
    "__reduce__",
    "__reduce_ex__",
    "__repr__",
    "__setattr__",
    "__setstate__",
    "__sizeof__",
    "__str__",
    "__subclasshook__",
    "_checkClosed",
    "_checkReadable",
    "_checkSeekable",
    "_checkWritable",
    "_finalizing",
    "buffer",
    "close",
    "closed",
    "detach",
    "encoding",
    "errors",
    "fileno",
    "flush",
    "getbuffer",
    "getvalue",
    "isatty",
    "line_buffering",
    "name",
    "newlines",
    "read",
    "read1",
    "readable",
    "readinto",
    "readinto1",
    "readline",
    "readlines",
    "reconfigure",
    "seek",
    "seekable",
    "tell",
    "truncate",
    "writable",
    "write",
    "write_through",
    "writelines",
];

/// CPython 3.12.3's `open_spec`: `dir(_io.open)`.
const OPEN_SPEC: &[&str] = &[
    "__call__",
    "__class__",
    "__delattr__",
    "__dir__",
    "__doc__",
    "__eq__",
    "__format__",
    "__ge__",
    "__getattribute__",
    "__getstate__",
    "__gt__",
    "__hash__",
    "__init__",
    "__init_subclass__",
    "__le__",
    "__lt__",
    "__module__",
    "__name__",
    "__ne__",
    "__new__",
    "__qualname__",
    "__reduce__",
    "__reduce_ex__",
    "__repr__",
    "__self__",
    "__setattr__",
    "__sizeof__",
    "__str__",
    "__subclasshook__",
    "__text_signature__",
];

fn str_list(names: &[&str]) -> Value {
    Value::list(names.iter().map(|n| Value::string(*n)).collect())
}

/// `_to_stream(read_data)`.
pub(super) fn to_stream(interp: &mut Interpreter, read_data: &Value) -> Result<Value> {
    let bytes_cls = import_attr(interp, "builtins", "bytes")?;
    let class = if super::support::isinstance(interp, read_data, &bytes_cls)? {
        import_attr(interp, "io", "BytesIO")?
    } else {
        import_attr(interp, "io", "StringIO")?
    };
    call(interp, &class, std::slice::from_ref(read_data))
}

pub(super) fn to_stream_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_to_stream", &["read_data"]);
    let b = bind(&SIG, args)?;
    to_stream(interp, &b.req(0))
}

/// `handle.<method>.return_value`.
fn handle_return_value(interp: &mut Interpreter, open: &OpenState, method: &str) -> Result<Value> {
    let m = getattr(interp, &open.handle, method)?;
    getattr(interp, &m, "return_value")
}

/// `_read_side_effect(*args, **kwargs)`.
pub(super) fn read_side_effect(
    interp: &mut Interpreter,
    open: &Rc<OpenState>,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let value = handle_return_value(interp, open, "read")?;
    if !value.is_none() {
        return Ok(value);
    }
    let (pos, kw) = split_args(args);
    let stream = open.stream.borrow().clone();
    call_method(interp, &stream, "read", &pos, &kw)
}

/// `_readlines_side_effect(*args, **kwargs)`.
pub(super) fn readlines_side_effect(
    interp: &mut Interpreter,
    open: &Rc<OpenState>,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let value = handle_return_value(interp, open, "readlines")?;
    if !value.is_none() {
        return Ok(value);
    }
    let (pos, kw) = split_args(args);
    let stream = open.stream.borrow().clone();
    call_method(interp, &stream, "readlines", &pos, &kw)
}

/// `_next_side_effect()`.
pub(super) fn next_side_effect(
    interp: &mut Interpreter,
    open: &Rc<OpenState>,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("mock_open.<locals>._next_side_effect", &[]);
    bind(&SIG, args)?;
    let value = handle_return_value(interp, open, "readline")?;
    if !value.is_none() {
        return Ok(value);
    }
    let stream = open.stream.borrow().clone();
    builtin(interp, "next", &[stream])
}

/// Where a `_iter_side_effect()` / `_readline_side_effect()` generator is.
enum Phase {
    /// Not started.
    Start,
    /// `while True: yield handle.readline.return_value`.
    Repeat,
    /// `for line in _state[0]: yield line`.
    Lines(Value),
    /// `while True: yield _state[0].readline()` (readline only).
    Readline,
    /// Finished.
    Done,
}

struct GenState {
    open: Rc<OpenState>,
    phase: Phase,
    /// `_readline_side_effect` continues with `readline()` after the lines.
    readline_tail: bool,
}

fn advance(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let taken = state_rc
        .borrow_mut()
        .downcast_mut::<Option<GenState>>()
        .map(Option::take);
    let mut st = match taken {
        Some(Some(st)) => st,
        Some(None) => {
            return Err(PyError::named("ValueError", "generator already executing"));
        }
        None => {
            return Err(PyError::runtime(
                "mock_open generator state corrupted".into(),
            ));
        }
    };
    let result = step(interp, &mut st);
    if let Some(slot) = state_rc.borrow_mut().downcast_mut::<Option<GenState>>() {
        *slot = Some(st);
    }
    result.map_err(|e| interp.pep479_wrap_stop_iteration(e))
}

fn step(interp: &mut Interpreter, st: &mut GenState) -> Result<Option<Value>> {
    loop {
        match &st.phase {
            Phase::Start => {
                let value = handle_return_value(interp, &st.open, "readline")?;
                if !value.is_none() {
                    st.phase = Phase::Repeat;
                    return Ok(Some(value));
                }
                let stream = st.open.stream.borrow().clone();
                let it = builtin(interp, "iter", &[stream])?;
                st.phase = Phase::Lines(it);
            }
            Phase::Repeat => {
                let value = handle_return_value(interp, &st.open, "readline")?;
                return Ok(Some(value));
            }
            Phase::Lines(it) => {
                let it = it.clone();
                match try_except(interp, "StopIteration", |interp| {
                    builtin(interp, "next", &[it])
                })? {
                    Ok(line) => return Ok(Some(line)),
                    Err(_) => {
                        st.phase = if st.readline_tail {
                            Phase::Readline
                        } else {
                            Phase::Done
                        };
                    }
                }
            }
            Phase::Readline => {
                let stream = st.open.stream.borrow().clone();
                return call_method(interp, &stream, "readline", &[], &[]).map(Some);
            }
            Phase::Done => return Ok(None),
        }
    }
}

fn generator(open: &Rc<OpenState>, readline_tail: bool) -> Value {
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(Some(GenState {
            open: Rc::clone(open),
            phase: Phase::Start,
            readline_tail,
        })),
        advance,
        "generator",
        "generator",
        None,
    )))
}

/// `_iter_side_effect()`: a fresh generator.
pub(super) fn iter_side_effect(
    interp: &mut Interpreter,
    open: &Rc<OpenState>,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("mock_open.<locals>._iter_side_effect", &[]);
    bind(&SIG, args)?;
    let _ = interp;
    Ok(generator(open, false))
}

/// `reset_data(*args, **kwargs)`.
pub(super) fn reset_data(
    interp: &mut Interpreter,
    open: &Rc<OpenState>,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = args;
    let stream = to_stream(interp, &open.read_data)?;
    *open.stream.borrow_mut() = stream;
    let readline = getattr(interp, &open.handle, "readline")?;
    let current = getattr(interp, &readline, "side_effect")?;
    let generator_now = open.readline.borrow().clone();
    if super::support::eq(interp, &current, &generator_now)? {
        // Only reset the side effect if the user hasn't overridden it.
        let fresh = generator(open, true);
        *open.readline.borrow_mut() = fresh.clone();
        setattr(interp, &readline, "side_effect", fresh)?;
    }
    super::support::default()
}

/// `mock_open(mock=None, read_data='')`.
pub(super) fn mock_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("mock_open", &["mock", "read_data"]).defaults(2);
    let b = bind(&SIG, args)?;
    let mut mock = b.or_none(0);
    let read_data = b.or(1, || Value::string(""));
    let st = state()?;

    let stream = to_stream(interp, &read_data)?;

    let mut file_spec = super::support::global("file_spec")?;
    if file_spec.is_none() {
        file_spec = str_list(FILE_SPEC);
        set_global("file_spec", file_spec.clone())?;
    }
    let mut open_spec = super::support::global("open_spec")?;
    if open_spec.is_none() {
        open_spec = str_list(OPEN_SPEC);
        set_global("open_spec", open_spec.clone())?;
    }
    let magic_mock = cls_value(&st.magic_mock);
    if mock.is_none() {
        mock = call_kws(
            interp,
            &magic_mock,
            &[],
            &[("name", Value::string("open")), ("spec", open_spec)],
        )?;
    }

    let handle = call_kws(interp, &magic_mock, &[], &[("spec", file_spec)])?;
    let enter = getattr(interp, &handle, "__enter__")?;
    setattr(interp, &enter, "return_value", handle.clone())?;

    for method in ["write", "read", "readline", "readlines"] {
        let m = getattr(interp, &handle, method)?;
        setattr(interp, &m, "return_value", Value::none())?;
    }

    let open = Rc::new(OpenState {
        handle: handle.clone(),
        stream: RefCell::new(stream),
        readline: RefCell::new(Value::none()),
        read_data,
    });

    let read = getattr(interp, &handle, "read")?;
    let read_effect = make_function(
        Closure::OpenRead(Rc::clone(&open)),
        "_read_side_effect",
        "mock_open.<locals>._read_side_effect",
    )?;
    setattr(interp, &read, "side_effect", read_effect)?;

    let readline_gen = generator(&open, true);
    *open.readline.borrow_mut() = readline_gen.clone();
    let readline = getattr(interp, &handle, "readline")?;
    setattr(interp, &readline, "side_effect", readline_gen)?;

    let readlines = getattr(interp, &handle, "readlines")?;
    let readlines_effect = make_function(
        Closure::OpenReadlines(Rc::clone(&open)),
        "_readlines_side_effect",
        "mock_open.<locals>._readlines_side_effect",
    )?;
    setattr(interp, &readlines, "side_effect", readlines_effect)?;

    let iter_m = getattr(interp, &handle, "__iter__")?;
    let iter_effect = make_function(
        Closure::OpenIter(Rc::clone(&open)),
        "_iter_side_effect",
        "mock_open.<locals>._iter_side_effect",
    )?;
    setattr(interp, &iter_m, "side_effect", iter_effect)?;

    let next_m = getattr(interp, &handle, "__next__")?;
    let next_effect = make_function(
        Closure::OpenNext(Rc::clone(&open)),
        "_next_side_effect",
        "mock_open.<locals>._next_side_effect",
    )?;
    setattr(interp, &next_m, "side_effect", next_effect)?;

    let reset = make_function(
        Closure::OpenReset(open),
        "reset_data",
        "mock_open.<locals>.reset_data",
    )?;
    setattr(interp, &mock, "side_effect", reset)?;
    setattr(interp, &mock, "return_value", handle)?;
    let _ = to_str;
    let _ = error_is;
    Ok(mock)
}
