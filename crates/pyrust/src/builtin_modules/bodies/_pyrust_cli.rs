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

    /// `python -m platform [terse | --terse] [nonaliased | --nonaliased]`.
    fn platform() -> Result<Value> {
        crate::builtin_modules::platform::run_main(_interp)
    }

    /// `python -m symtable [filename]`.
    fn symtable() -> Result<Value> {
        crate::builtin_modules::symtable::run_main(_interp)
    }

    /// `python -m modulefinder [options] script`.
    fn modulefinder() -> Result<Value> {
        crate::builtin_modules::modulefinder::run_main(_interp)
    }

    /// `python -m pickletools [options] [pickle_file ...]`.
    fn pickletools() -> Result<Value> {
        crate::builtin_modules::pickletools::run_main(_interp)
    }

    /// `python -m this`.
    fn this() -> Result<Value> {
        crate::builtin_modules::this::prepare_module(_interp);
        Ok(Value::none())
    }

    /// `python -m heapq`.
    fn heapq() -> Result<Value> {
        crate::builtin_modules::heapq::run_main(_interp)
    }

    /// `python -m wsgiref.simple_server`.
    fn wsgiref_simple_server() -> Result<Value> {
        crate::builtin_modules::wsgiref_simple_server::run_main(_interp)
    }
}
