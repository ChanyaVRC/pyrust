// `dbm.gnu` module — re-exports `_gdbm` as a `dbm` submodule (issue #3982).
//
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs`.
// Reference: CPython 3.12.3 `Lib/dbm/gnu.py`.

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
    let gdbm_mod = interp.load_module("_gdbm")?;
    for name in ["error", "open", "open_flags"] {
        let val = interp.get_attr(&gdbm_mod, name)?;
        module.borrow_mut().insert_attr(name.to_string(), val);
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("dbm"),
        "__doc__" => Value::string("Provide the _gdbm module as a dbm submodule."),
    }
}
