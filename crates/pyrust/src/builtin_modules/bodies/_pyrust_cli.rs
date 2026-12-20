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

    /// `python -m asyncio`.
    fn asyncio() -> Result<Value> {
        crate::builtin_modules::asyncio_main::run_main(_interp, None)
    }

    /// `python -m shlex [filename]`.
    fn shlex() -> Result<Value> {
        crate::builtin_modules::shlex::run_main(_interp)
    }

    /// `python -m cgi`.
    fn cgi() -> Result<Value> {
        crate::builtin_modules::cgi::run_main(_interp)
    }

    /// Internal callback scheduled on the event loop thread by
    /// `asyncio.__main__.AsyncIOInteractiveConsole.runcode`.
    #[native_state(crate::builtin_modules::asyncio_main::ReplCallbackState)]
    class _AsyncioReplCallback {
        fn __call__(args) -> Result<Value> {
            let this = args
                .first()
                .map(|a| &a.value)
                .ok_or_else(|| crate::error::PyError::named("TypeError", "missing self"))?;
            crate::builtin_modules::asyncio_main::run_callback_impl(_interp, this)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MODULE_NAME, REGS};
    use crate::builtin_modules::is_builtin_module;
    use crate::interpreter::Interpreter;

    #[test]
    fn pyrust_cli_imports_cleanly_and_exposes_expected_entrypoints() {
        assert_eq!(MODULE_NAME, "_pyrust_cli");
        assert!(is_builtin_module("_pyrust_cli"));
        assert!(
            !REGS.is_empty(),
            "_pyrust_cli must register its native callables"
        );

        let mut interp = Interpreter::default();
        let src = r#"
import sys
import _pyrust_cli

assert sys.modules["_pyrust_cli"] is _pyrust_cli
assert _pyrust_cli.__name__ == "_pyrust_cli"
assert _pyrust_cli.__package__ == ""
assert _pyrust_cli.__spec__ is not None
assert _pyrust_cli.__spec__.name == "_pyrust_cli"

expected_fns = (
    "code",
    "http_server",
    "platform",
    "symtable",
    "modulefinder",
    "pickletools",
    "this",
    "heapq",
    "wsgiref_simple_server",
    "asyncio",
    "shlex",
    "cgi",
)
for name in expected_fns:
    fn = getattr(_pyrust_cli, name)
    assert callable(fn), f"_pyrust_cli.{name} should be callable"

assert isinstance(_pyrust_cli._AsyncioReplCallback, type)
assert callable(_pyrust_cli._AsyncioReplCallback.__call__)
"#;
        interp
            .exec_source(src, None, None)
            .expect("_pyrust_cli import and entrypoint metadata check should succeed");
    }

    #[test]
    fn pyrust_cli_safe_entrypoints_and_callback_contract() {
        let mut interp = Interpreter::default();
        let src = r#"
import io
import sys
import _pyrust_cli

orig_stdout = sys.stdout
orig_stdin = sys.stdin
orig_argv = list(sys.argv)

try:
    # 1. `_pyrust_cli.heapq()` runs the pure in-memory doctest self-check.
    buf = io.StringIO()
    sys.stdout = buf
    _pyrust_cli.heapq()
    heap_out = buf.getvalue()
    assert "TestResults(failed=0," in heap_out, repr(heap_out)

    # 2. `_pyrust_cli.platform()` prints platform info and exits with 0.
    buf = io.StringIO()
    sys.stdout = buf
    sys.argv = ["platform.py", "--terse"]
    try:
        _pyrust_cli.platform()
        assert False, "expected SystemExit(0) from _pyrust_cli.platform()"
    except SystemExit as exc:
        assert exc.code == 0, exc.code
    plat_out = buf.getvalue().strip()
    assert len(plat_out) > 0, repr(plat_out)

    # 3. `_pyrust_cli.shlex()` reads from `sys.stdin` when no filename is passed.
    buf = io.StringIO()
    sys.stdout = buf
    sys.stdin = io.StringIO("alpha 'beta gamma'\n")
    sys.argv = ["shlex.py"]
    _pyrust_cli.shlex()
    shlex_out = buf.getvalue()
    assert "alpha" in shlex_out and "beta gamma" in shlex_out, repr(shlex_out)

    # 4. `_pyrust_cli.pickletools()` prints help and exits cleanly on `--help`.
    buf = io.StringIO()
    sys.stdout = buf
    sys.argv = ["pickletools.py", "--help"]
    try:
        _pyrust_cli.pickletools()
        assert False, "expected SystemExit(0) for --help"
    except SystemExit as exc:
        assert exc.code == 0, exc.code
    assert "usage:" in buf.getvalue().lower(), repr(buf.getvalue())

    # 5. Bare `_AsyncioReplCallback()` rejects invocation without native state.
    bare_cb = _pyrust_cli._AsyncioReplCallback()
    try:
        bare_cb()
        assert False, "expected RuntimeError for uninitialized _AsyncioReplCallback"
    except RuntimeError as exc:
        assert "_AsyncioReplCallback" in str(exc) and "not initialized" in str(exc), str(exc)
finally:
    sys.stdout = orig_stdout
    sys.stdin = orig_stdin
    sys.argv = orig_argv
"#;
        interp
            .exec_source(src, None, None)
            .expect("_pyrust_cli helper contracts should pass in isolated interpreter");
    }
}
