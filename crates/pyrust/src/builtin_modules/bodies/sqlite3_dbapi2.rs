// `sqlite3.dbapi2` submodule — 100% native Rust implementation of CPython
// 3.12.3's `Lib/sqlite3/dbapi2.py` (issues #3225, #3647).
//
// The DB-API 2.0 surface is built once by the native `sqlite3` package
// (`sqlite3.rs`); `post_load_init` re-exports it here in `dbapi2.py`'s
// namespace order and binds the submodule on its parent, so
// `import sqlite3.dbapi2` and `from sqlite3 import dbapi2` see the same
// objects as `sqlite3`.  Like `dbapi2.py`, the module has its own PEP 562
// `__getattr__` for the deprecated `version` / `version_info`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};
use pyrust_derive::pyrust_module;

/// Names `dbapi2.py` moves after `converters` (`import *` order) and the
/// tail it defines itself, in CPython 3.12.3's `vars()` order.
const TAIL_ORDER: [&str; 15] = [
    "_deprecated_version",
    "_deprecated_names",
    "paramstyle",
    "apilevel",
    "Date",
    "Time",
    "Timestamp",
    "DateFromTicks",
    "TimeFromTicks",
    "TimestampFromTicks",
    "_deprecated_version_info",
    "sqlite_version_info",
    "Binary",
    "__getattr__",
    "__package__",
];

/// Parent attributes that `sqlite3.dbapi2` does not have.
const PARENT_ONLY: [&str; 3] = ["dbapi2", "dump", "__getattr__"];

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let parent_val = interp.load_module("sqlite3")?;
    let ValueKind::PyModule(parent_rc) = parent_val.kind() else {
        return Ok(());
    };
    let parent_attrs: Vec<(String, Value)> = parent_rc
        .borrow()
        .attrs
        .iter()
        .filter(|(k, _)| !k.starts_with("__") && !PARENT_ONLY.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    {
        let mut mod_ref = module.borrow_mut();
        for (k, v) in parent_attrs {
            mod_ref.attrs.insert(k, v);
        }
        for name in TAIL_ORDER {
            if let Some(value) = mod_ref.attrs.shift_remove(name) {
                mod_ref.attrs.insert(name.to_string(), value);
            }
        }
    }
    parent_rc
        .borrow_mut()
        .attrs
        .insert("dbapi2".to_string(), Value::py_module(Rc::clone(module)));
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("sqlite3"),
    }

    fn __getattr__(args) -> Result<Value> {
        crate::builtin_modules::sqlite3::deprecated_getattr(_interp, MODULE_NAME, args)
    }
}
