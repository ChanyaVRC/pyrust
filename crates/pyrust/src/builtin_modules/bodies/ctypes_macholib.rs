// `ctypes.macholib` package — 100% native-Rust port of CPython 3.12.3's
// `Lib/ctypes/macholib/__init__.py` (issue #3983).

use pyrust_derive::pyrust_module;

use crate::value::Value;

const MODULE_DOC: &str = "\nEnough Mach-O to make your head spin.\n\nSee the relevant header files in /usr/include/mach-o\n\nAnd also Apple's documentation.\n";

pyrust_module! {
    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__package__" => Value::string("ctypes.macholib"),
        "__path__" => Value::list(Vec::new()),
        "__version__" => Value::string("1.0"),
    }
}
