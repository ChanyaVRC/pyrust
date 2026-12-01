// `rlcompleter` module — 100% native Rust port of CPython 3.12.3's
// `Lib/rlcompleter.py` (issues #3228, #3598); no Python source is injected.
//
// The public surface is the source's: `Completer` (`__init__`, `complete`,
// `_callable_postfix`, `global_matches`, `attr_matches`), `get_class_members`
// and `__all__`, plus the source's imports (`atexit`, `builtins`, `inspect`,
// `keyword`, `re`, `__main__`) and the import-time `readline` hookup
// (`readline.set_completer(Completer().complete)`, the `atexit` release and
// `_readline_available`), in the source's namespace order.
//
// As in the source, the methods read the module globals at call time and go
// through the Python protocols (`self.namespace`, `self.matches`,
// `self.attr_matches`, `self.global_matches`, `self._callable_postfix`,
// `re.match`, `eval`, `dir`, `inspect.signature`), so subclasses and patched
// globals behave as in CPython.
//
// Layout of `bodies/rlcompleter/`: `api` (the methods and `get_class_members`),
// `support` (module state and shared Python operations), `docs` (CPython's
// docstrings).
//
// Reference: <https://docs.python.org/3.12/library/rlcompleter.html>

#[path = "rlcompleter/api.rs"]
mod api;
#[path = "rlcompleter/docs.rs"]
mod docs;
#[path = "rlcompleter/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::try_except;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

/// `__all__`.
const ALL: [&str; 1] = ["Completer"];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 12] = [
    "__doc__",
    "atexit",
    "builtins",
    "inspect",
    "keyword",
    "re",
    "__main__",
    "__all__",
    "Completer",
    "get_class_members",
    "readline",
    "_readline_available",
];

/// The docstring of a native `rlcompleter` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Bind what `Lib/rlcompleter.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    support::install(module);
    // import atexit, builtins, inspect, keyword, re, __main__
    let atexit = interp.load_module("atexit")?;
    let builtins = interp.load_module("builtins")?;
    let inspect = interp.load_module("inspect")?;
    let keyword = interp.load_module("keyword")?;
    let re = interp.load_module("re")?;
    let main = interp.load_module("__main__")?;
    {
        let mut m = module.borrow_mut();
        for (name, value) in [
            ("__doc__", Value::string(docs::MODULE_DOC)),
            ("atexit", atexit.clone()),
            ("builtins", builtins),
            ("inspect", inspect),
            ("keyword", keyword),
            ("re", re),
            ("__main__", main),
            (
                "__all__",
                Value::list(ALL.iter().map(|name| Value::string(*name)).collect()),
            ),
        ] {
            m.insert_attr(name.to_string(), value);
        }
    }

    // try:
    //     import readline
    // except ImportError:
    //     _readline_available = False
    // else:
    //     readline.set_completer(Completer().complete)
    //     atexit.register(lambda: readline.set_completer(None))
    //     _readline_available = True
    let readline = try_except(interp, "ImportError", |interp| {
        interp.load_module("readline")
    })?;
    let available = match readline {
        Ok(readline) => {
            let class = module.borrow().get_attr_value("Completer");
            let class = class.ok_or_else(|| {
                crate::error::PyError::runtime("rlcompleter: Completer is missing".into())
            })?;
            let completer = support::call(interp, class, &[])?;
            let complete = interp.get_attr(&completer, "complete")?;
            support::method(interp, &readline, "set_completer", &[complete])?;
            // Release references early at shutdown (the readline module's
            // contents are quasi-immortal, and the completer function holds a
            // reference to globals).
            let release = interp.get_attr(&readline, "set_completer")?;
            support::method(interp, &atexit, "register", &[release, Value::none()])?;
            module
                .borrow_mut()
                .insert_attr("readline".to_string(), readline);
            true
        }
        Err(_) => false,
    };

    let mut m = module.borrow_mut();
    m.insert_attr("_readline_available".to_string(), Value::bool_(available));
    let attrs = &mut m.attrs;
    for name in MODULE_ORDER.iter().rev() {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
    Ok(())
}

pyrust_module! {
    class Completer {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            api::init(_interp, args)
        }

        fn complete(args) -> Result<Value> {
            api::complete(_interp, args)
        }

        fn _callable_postfix(args) -> Result<Value> {
            api::callable_postfix(_interp, args)
        }

        fn global_matches(args) -> Result<Value> {
            api::global_matches(_interp, args)
        }

        fn attr_matches(args) -> Result<Value> {
            api::attr_matches(_interp, args)
        }
    }

    fn get_class_members(args) -> Result<Value> {
        api::get_class_members(_interp, args)
    }
}
