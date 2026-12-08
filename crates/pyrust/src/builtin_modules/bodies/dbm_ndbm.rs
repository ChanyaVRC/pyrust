// `dbm.ndbm` module — re-exports `_dbm` as a `dbm` submodule (issue #3982).
//
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs`.
// Reference: CPython 3.12.3 `Lib/dbm/ndbm.py`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let dbm_mod = interp.load_module("_dbm")?;
    for name in ["error", "library", "open"] {
        let val = interp.get_attr(&dbm_mod, name)?;
        module.borrow_mut().insert_attr(name.to_string(), val);
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("dbm"),
        "__doc__" => Value::string("Provide the _dbm module as a dbm submodule."),
    }
}
