// `sre_constants` — deprecated CPython 3.12.3 alias for `re._constants`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::call_kw;
use crate::error::Result;
use crate::interpreter::{Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value, ValueKind};

pub(crate) fn init_deprecated_sre_alias(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
    alias_name: &str,
    target_name: &str,
) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings, "warn")?;
    let dep = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string(format!("module '{alias_name}' is deprecated")),
            dep,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    let target = interp.load_module(target_name)?;
    let pairs: Vec<(String, Value)> = match target.kind() {
        ValueKind::PyModule(m) => m.borrow().collect_bound_attrs(|k, _| !k.starts_with("__")),
        _ => Vec::new(),
    };

    let mut dst = module.borrow_mut();
    dst.insert_attr("warnings".to_string(), warnings);
    dst.insert_attr("_".to_string(), target);
    for (k, v) in pairs {
        dst.insert_attr(k, v);
    }
    Ok(())
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    init_deprecated_sre_alias(interp, module, "sre_constants", "re._constants")
}

pyrust_module! {}
