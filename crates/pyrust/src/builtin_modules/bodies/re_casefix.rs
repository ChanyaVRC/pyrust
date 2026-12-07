// `re._casefix` — native Rust port of CPython 3.12.3's `Lib/re/_casefix.py`.
//
// Exposes `_EXTRA_CASES`, mapping lowercased Unicode code points to tuples of
// other lowercased code points sharing the same uppercase mapping.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::re_mod::unicode::EXTRA_CASES;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyDict, PyModule, Value};

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let extra = Value::dict(PyDict::default());
    for &(key, vals) in EXTRA_CASES {
        let tup = Value::tuple(vals.iter().map(|&v| Value::int(i64::from(v))).collect());
        interp.dict_set_value(&extra, Value::int(i64::from(key)), tup)?;
    }
    module
        .borrow_mut()
        .insert_attr("_EXTRA_CASES".to_string(), extra);
    Ok(())
}

pyrust_module! {}
