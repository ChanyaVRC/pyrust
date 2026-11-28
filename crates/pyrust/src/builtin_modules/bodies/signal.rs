// `signal` module — 100% native Rust port of CPython 3.12.3's `Lib/signal.py`
// (issues #3209, #3506).
//
// `Lib/signal.py` is `from _signal import *` plus the `Signals` / `Handlers`
// (and POSIX `Sigmasks`) `IntEnum`s and wrappers that turn the plain ints of
// `_signal` (`bodies/_signal.rs`) into enum members.  `post_load_init` does
// the same here: it re-exports the `_signal` names, then builds the enums
// with the native `IntEnum._convert_` over the module's own constants, which
// rebinds `SIGINT`, `SIG_DFL`, ... to the enum members exactly as CPython
// does.  `signal()`, `getsignal()` and `valid_signals()` are the wrappers
// (`_enum_to_int` on the way in, `_int_to_enum` on the way out).  No Python
// source is injected.
//
// Reference: CPython 3.12 `Lib/signal.py`

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::_signal::{getsignal_impl, signal_impl, valid_signal_values};
#[cfg(unix)]
use crate::builtin_modules::_signal::{pthread_sigmask_impl, sigpending_impl};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

const SIG_SIGNAL: Sig = Sig {
    qualname: "signal",
    params: &["signalnum", "handler"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SIG_GETSIGNAL: Sig = Sig {
    qualname: "getsignal",
    params: &["signalnum"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SIG_VALID_SIGNALS: Sig = Sig {
    qualname: "valid_signals",
    params: &[],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
#[cfg(unix)]
const SIG_PTHREAD_SIGMASK: Sig = Sig {
    qualname: "pthread_sigmask",
    params: &["how", "mask"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
#[cfg(unix)]
const SIG_SIGPENDING: Sig = Sig {
    qualname: "sigpending",
    params: &[],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SIG_INT_TO_ENUM: Sig = Sig {
    qualname: "_int_to_enum",
    params: &["value", "enum_klass"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SIG_ENUM_TO_INT: Sig = Sig {
    qualname: "_enum_to_int",
    params: &["value"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

/// Module dunders `from _signal import *` never copies.
const SKIP_DUNDERS: &[&str] = &[
    "__name__",
    "__doc__",
    "__package__",
    "__loader__",
    "__spec__",
    "__file__",
    "__cached__",
    "__builtins__",
];

fn call(interp: &mut Interpreter, func: Value, args: Vec<Value>) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(func, &expanded)
}

fn call_builtin(interp: &mut Interpreter, name: &str, args: Vec<Value>) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let func = interp.get_attr(&builtins, name)?;
    call(interp, func, args)
}

/// `_int_to_enum(value, enum_klass)`: an `int` becomes the enum member, or
/// stays as is when it is not a known member.
fn int_to_enum(interp: &mut Interpreter, value: Value, enum_klass: Value) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let int_type = interp.get_attr(&builtins, "int")?;
    let is_int = call_builtin(interp, "isinstance", vec![value.clone(), int_type])?;
    if !matches!(is_int.kind(), ValueKind::Bool(true)) {
        return Ok(value);
    }
    match call(interp, enum_klass, vec![value.clone()]) {
        Ok(member) => Ok(member),
        Err(err) if err.class_name_is("ValueError") => Ok(value),
        Err(err) => Err(err),
    }
}

/// `_enum_to_int(value)`: `int(value)`, or the value itself when that fails.
fn enum_to_int(interp: &mut Interpreter, value: Value) -> Result<Value> {
    match call_builtin(interp, "int", vec![value.clone()]) {
        Ok(number) => Ok(number),
        Err(err) if err.class_name_is("ValueError") || err.class_name_is("TypeError") => Ok(value),
        Err(err) => Err(err),
    }
}

/// `set(_int_to_enum(x, Signals) for x in sigs_set)`.
#[cfg(unix)]
fn sigset_to_enums(interp: &mut Interpreter, sigs: Value) -> Result<Value> {
    let signals = module_global(interp, "Signals")?;
    let mut members = Vec::new();
    for number in interp.collect_iterable(&sigs)? {
        members.push(int_to_enum(interp, number, signals.clone())?);
    }
    call_builtin(interp, "set", vec![Value::list(members)])
}

/// A global of the `signal` module, looked up at call time like the Python
/// wrappers do.
fn module_global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = interp.load_module("signal")?;
    interp.get_attr(&module, name)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // `import _signal` / `from _signal import *`.
    let c_module = interp.load_module("_signal")?;
    let ValueKind::PyModule(c_rc) = c_module.kind() else {
        return Err(PyError::runtime("signal: _signal is not a module".into()));
    };
    let snapshot = c_rc.borrow().attrs_snapshot();
    {
        let mut m = module.borrow_mut();
        m.insert_attr("_signal".to_string(), c_module.clone());
        for (name, value) in snapshot {
            if name.starts_with('_')
                || SKIP_DUNDERS.contains(&name.as_str())
                || m.get_attr_value(&name).is_some()
            {
                continue;
            }
            m.insert_attr(name, value);
        }
    }

    // `from enum import IntEnum as _IntEnum`, then the three `_convert_`s.
    let enum_mod = interp.load_module("enum")?;
    let int_enum = interp.get_attr(&enum_mod, "IntEnum")?;
    module
        .borrow_mut()
        .insert_attr("_IntEnum".to_string(), int_enum.clone());
    let mut converts = Vec::new();
    for (name, filter_name) in [
        ("Signals", "_signals_filter"),
        ("Handlers", "_handlers_filter"),
        ("Sigmasks", "_sigmasks_filter"),
    ] {
        // The private filter helpers never stay visible on the module.
        let filter = module.borrow_mut().attrs.shift_remove(filter_name);
        // `if 'pthread_sigmask' in _globals:`
        if name == "Sigmasks" && module.borrow().get_attr_value("pthread_sigmask").is_none() {
            continue;
        }
        let filter = filter.ok_or_else(|| PyError::runtime("signal: missing filter".into()))?;
        converts.push((name, filter));
    }
    let convert = interp.get_attr(&int_enum, "_convert_")?;
    for (name, filter) in converts {
        call(
            interp,
            convert.clone(),
            vec![Value::string(name), Value::string("signal"), filter],
        )?;
    }
    Ok(())
}

/// `lambda name: name.isupper() and (name.startswith('SIG') and not
/// name.startswith('SIG_')) or name.startswith('CTRL_')`.
fn is_signals_name(name: &str) -> bool {
    let cased = name.chars().any(char::is_alphabetic);
    let upper = cased && !name.chars().any(char::is_lowercase);
    (upper && name.starts_with("SIG") && !name.starts_with("SIG_")) || name.starts_with("CTRL_")
}

fn filter_name(args: &[ExpandedCallArg]) -> Option<String> {
    match args.first().map(|a| a.value.kind()) {
        Some(ValueKind::Str(s)) => Some(s.to_string()),
        _ => None,
    }
}

pyrust_module! {
    constants {
        "__doc__" => Value::none(),
    }

    fn signal(args) -> Result<Value> {
        let mut bound = bind(&SIG_SIGNAL, args)?;
        let signalnum = bound.take_or_none(0);
        let handler = bound.take_or_none(1);
        let signalnum = enum_to_int(_interp, signalnum)?;
        let handler = enum_to_int(_interp, handler)?;
        let old = signal_impl(_interp, &signalnum, handler)?;
        let handlers = module_global(_interp, "Handlers")?;
        int_to_enum(_interp, old, handlers)
    }

    fn getsignal(args) -> Result<Value> {
        let mut bound = bind(&SIG_GETSIGNAL, args)?;
        let signalnum = bound.take_or_none(0);
        let handler = getsignal_impl(_interp, &signalnum)?;
        let handlers = module_global(_interp, "Handlers")?;
        int_to_enum(_interp, handler, handlers)
    }

    #[cfg(unix)]
    fn pthread_sigmask(args) -> Result<Value> {
        let mut bound = bind(&SIG_PTHREAD_SIGMASK, args)?;
        let how = bound.take_or_none(0);
        let mask = bound.take_or_none(1);
        let previous = pthread_sigmask_impl(_interp, &how, &mask)?;
        sigset_to_enums(_interp, previous)
    }

    #[cfg(unix)]
    fn sigpending(args) -> Result<Value> {
        bind(&SIG_SIGPENDING, args)?;
        let pending = sigpending_impl(_interp)?;
        sigset_to_enums(_interp, pending)
    }

    fn valid_signals(args) -> Result<Value> {
        bind(&SIG_VALID_SIGNALS, args)?;
        let signals = module_global(_interp, "Signals")?;
        let mut members = Vec::new();
        for number in valid_signal_values() {
            members.push(int_to_enum(_interp, number, signals.clone())?);
        }
        call_builtin(_interp, "set", vec![Value::list(members)])
    }

    fn _int_to_enum(args) -> Result<Value> {
        let mut bound = bind(&SIG_INT_TO_ENUM, args)?;
        let value = bound.take_or_none(0);
        let enum_klass = bound.take_or_none(1);
        int_to_enum(_interp, value, enum_klass)
    }

    fn _enum_to_int(args) -> Result<Value> {
        let mut bound = bind(&SIG_ENUM_TO_INT, args)?;
        let value = bound.take_or_none(0);
        enum_to_int(_interp, value)
    }

    fn _signals_filter(args) -> Result<Value> {
        let _ = _interp;
        Ok(Value::bool_(filter_name(args).is_some_and(|n| is_signals_name(&n))))
    }

    fn _handlers_filter(args) -> Result<Value> {
        let _ = _interp;
        Ok(Value::bool_(
            filter_name(args).is_some_and(|n| n == "SIG_DFL" || n == "SIG_IGN"),
        ))
    }

    fn _sigmasks_filter(args) -> Result<Value> {
        let _ = _interp;
        Ok(Value::bool_(filter_name(args).is_some_and(|n| {
            matches!(n.as_str(), "SIG_BLOCK" | "SIG_UNBLOCK" | "SIG_SETMASK")
        })))
    }
}
