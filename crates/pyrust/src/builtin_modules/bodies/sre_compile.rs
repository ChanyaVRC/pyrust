// `sre_compile` — deprecated CPython 3.12.3 alias for `re._compiler`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::sre_constants::init_deprecated_sre_alias;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::PyModule;

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    init_deprecated_sre_alias(interp, module, "sre_compile", "re._compiler")
}

pyrust_module! {}
