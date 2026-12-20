// `ensurepip.__main__` submodule — 100% native Rust (issue #3267).
//
// Reference: <https://docs.python.org/3.12/library/ensurepip.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

/// Post-load initialization: bind CPython's `Lib/ensurepip/__main__.py`
/// module-level imports (`ensurepip`, `sys`).
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let ensurepip_mod = interp.load_module("ensurepip")?;
    let sys_mod = interp.load_module("sys")?;
    let mut m = module.borrow_mut();
    m.insert_attr("ensurepip".to_string(), ensurepip_mod);
    m.insert_attr("sys".to_string(), sys_mod);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("ensurepip"),
    }
}
