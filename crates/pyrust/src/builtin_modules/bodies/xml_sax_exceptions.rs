// `xml.sax._exceptions` — 100% native-Rust port of CPython 3.12.3's
// `Lib/xml/sax/_exceptions.py` (issue #3975).
//
// Re-exports the exact identical exception classes defined on `xml.sax`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

const EXCEPTION_NAMES: &[&str] = &[
    "SAXException",
    "SAXParseException",
    "SAXNotRecognizedException",
    "SAXNotSupportedException",
    "SAXReaderNotAvailable",
];

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let sax_mod = interp.load_module("xml.sax")?;
    for &name in EXCEPTION_NAMES {
        let cls = interp.get_attr(&sax_mod, name)?;
        module.borrow_mut().insert_attr(name.to_string(), cls);
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("xml.sax"),
    }
}
