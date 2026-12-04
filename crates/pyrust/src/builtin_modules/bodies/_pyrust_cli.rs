// `_pyrust_cli` — private native entry points for `pyrust -m <module>` of
// stdlib modules whose CPython `if __name__ == "__main__":` block is bare
// module code with no `main()` to call (`code`, `http.server`). The blocks
// themselves live in those modules (`run_main`); this module only makes them
// callable without adding names to the CPython-shaped namespaces of `code`
// and `http.server`.

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

pyrust_module! {
    /// `python -m code [-q]`.
    fn code() -> Result<Value> {
        crate::builtin_modules::code::run_main(_interp)
    }

    /// `python -m http.server [--cgi] [-b ADDRESS] [-d DIRECTORY] [-p VERSION] [port]`.
    fn http_server() -> Result<Value> {
        crate::builtin_modules::http_server::run_main(_interp)
    }
}
