// `_frozen_importlib` module — 100% native-Rust implementation of CPython
// 3.12's core bootstrap import machinery (`ModuleSpec`, `BuiltinImporter`,
// `FrozenImporter`, `spec_from_loader`, `module_from_spec`, `_find_spec`,
// `_init_module_attrs`, `_load_module_shim`).
//
// Aliased as `importlib._bootstrap` once `importlib` is imported (with
// `__name__ == 'importlib._bootstrap'` and `__package__ == 'importlib'`,
// matching CPython 3.12.3).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::PyValue;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let machinery = crate::builtin_modules::importlib_machinery::bootstrap_machinery(interp)?;
    for name in ["ModuleSpec", "BuiltinImporter", "FrozenImporter"] {
        if let Ok(val) = interp.get_attr(&machinery, name) {
            module.borrow_mut().insert_attr(name.to_string(), val);
        }
    }
    let util = crate::builtin_modules::importlib_util::bootstrap_util(interp)?;
    for name in [
        "spec_from_loader",
        "module_from_spec",
        "_find_spec",
        "_init_module_attrs",
    ] {
        if let Ok(val) = interp.get_attr(&util, name) {
            module.borrow_mut().insert_attr(name.to_string(), val);
        }
    }
    Ok(())
}

pyrust_module! {
    fn _load_module_shim(loader: PyValue, fullname: PyValue) -> Result<Value> {
        crate::builtin_modules::importlib_machinery::load_module_shim(_interp, &loader.0, &fullname.0)
    }
}
