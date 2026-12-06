// `sysconfig` module — 100% native Rust port of CPython 3.12.3's
// `Lib/sysconfig.py` (issues #3229, #3521); no Python source is injected.
//
// `Lib/sysconfig.py` exposes platform identification, the install schemes
// (`_INSTALL_SCHEMES`), path template expansion (`get_paths` / `get_path`) and
// the lazily computed configuration variables (`get_config_vars`).
//
// The port keeps the source's late-bound structure.  Everything the Python
// module keeps in globals (`_INSTALL_SCHEMES`, `_CONFIG_VARS`,
// `_CONFIG_VARS_INITIALIZED`, `_PROJECT_BASE`, `_PYTHON_BUILD`, `_PREFIX`, ...)
// is a real attribute of the module object, resolved on every call, and the
// functions reach each other (`get_paths` -> `_expand_vars` -> `_subst_vars` /
// `_extend_dict` / `get_config_vars` -> `_init_config_vars` -> `get_path`)
// through those attributes, so code that patches or resets them (pip,
// virtualenv, `sysconfig._CONFIG_VARS = None`) behaves as in CPython.  The
// module object is created per interpreter, so the cached configuration
// variables are per-interpreter state without any process-wide static.
//
// Known deviations from CPython 3.12.3:
// * there is no build-time `_sysconfigdata` module, so on POSIX
//   `_init_posix` synthesizes the small set of build variables PyRust can
//   answer (`EXT_SUFFIX`, `SOABI`, `SHLIB_SUFFIX`, `EXE`, `VERSION`, ...)
//   instead of loading the Makefile dump; `_generate_posix_vars`,
//   `_parse_makefile`, `_get_sysconfigdata_name`, `_main` and the
//   `_osx_support` / `_aix_support` hooks are not provided;
// * `threading` / `_CONFIG_VARS_LOCK` are not created (the interpreter state
//   is guarded by the GIL);
// * the `get_platform()` result on macOS is derived from the Darwin kernel
//   release rather than `_osx_support`.
//
// Reference: <https://docs.python.org/3.12/library/sysconfig.html>

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::importlib_util::{error_is, get_attr_opt};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, Value};

#[path = "sysconfig/docs.rs"]
mod docs;

/// The docstring of a native `sysconfig` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_NOARGS_PLATFORM: Sig = sig("get_platform", &[], 0);
const SIG_NOARGS_VERSION: Sig = sig("get_python_version", &[], 0);
const SIG_NOARGS_SCHEMES: Sig = sig("get_scheme_names", &[], 0);
const SIG_NOARGS_PATH_NAMES: Sig = sig("get_path_names", &[], 0);
const SIG_NOARGS_MAKEFILE: Sig = sig("get_makefile_filename", &[], 0);
const SIG_NOARGS_CONFIG_H: Sig = sig("get_config_h_filename", &[], 0);
const SIG_NOARGS_DEFAULT: Sig = sig("get_default_scheme", &[], 0);
const SIG_NOARGS_USERBASE: Sig = sig("_getuserbase", &[], 0);
const SIG_NOARGS_PREFERRED_SCHEMES: Sig = sig("_get_preferred_schemes", &[], 0);
const SIG_NOARGS_INIT: Sig = sig("_init_config_vars", &[], 0);
const SIG_GET_CONFIG_VAR: Sig = sig("get_config_var", &["name"], 0);
const SIG_GET_PATHS: Sig = sig("get_paths", &["scheme", "vars", "expand"], 3);
const SIG_GET_PATH: Sig = sig("get_path", &["name", "scheme", "vars", "expand"], 3);
const SIG_PARSE_CONFIG_H: Sig = sig("parse_config_h", &["fp", "vars"], 1);
const SIG_PREFERRED_SCHEME: Sig = sig("get_preferred_scheme", &["key"], 0);
const SIG_IS_PYTHON_BUILD: Sig = sig("is_python_build", &["check_home"], 1);
const SIG_EXPAND_MAKEFILE: Sig = sig("expand_makefile_vars", &["s", "vars"], 0);
const SIG_SAFE_REALPATH: Sig = sig("_safe_realpath", &["path"], 0);
const SIG_SUBST_VARS: Sig = sig("_subst_vars", &["s", "local_vars"], 0);
const SIG_EXTEND_DICT: Sig = sig("_extend_dict", &["target_dict", "other_dict"], 0);
const SIG_EXPAND_VARS: Sig = sig("_expand_vars", &["scheme", "vars"], 0);
const SIG_INIT_VARS: Sig = sig("_init_non_posix", &["vars"], 0);
const SIG_INIT_POSIX: Sig = sig("_init_posix", &["vars"], 0);
const SIG_PRINT_DICT: Sig = sig("_print_dict", &["title", "data"], 0);
const SIG_MAIN: Sig = sig("_main", &[], 0);

/// `__all__`.
const ALL: &[&str] = &[
    "get_config_h_filename",
    "get_config_var",
    "get_config_vars",
    "get_makefile_filename",
    "get_path",
    "get_path_names",
    "get_paths",
    "get_platform",
    "get_python_version",
    "get_scheme_names",
    "parse_config_h",
];

/// `_SCHEME_KEYS`.
const SCHEME_KEYS: &[&str] = &[
    "stdlib",
    "platstdlib",
    "purelib",
    "platlib",
    "include",
    "scripts",
    "data",
];

type Scheme = &'static [(&'static str, &'static str)];

const POSIX_PREFIX: Scheme = &[
    (
        "stdlib",
        "{installed_base}/{platlibdir}/python{py_version_short}",
    ),
    (
        "platstdlib",
        "{platbase}/{platlibdir}/python{py_version_short}",
    ),
    (
        "purelib",
        "{base}/lib/python{py_version_short}/site-packages",
    ),
    (
        "platlib",
        "{platbase}/{platlibdir}/python{py_version_short}/site-packages",
    ),
    (
        "include",
        "{installed_base}/include/python{py_version_short}{abiflags}",
    ),
    (
        "platinclude",
        "{installed_platbase}/include/python{py_version_short}{abiflags}",
    ),
    ("scripts", "{base}/bin"),
    ("data", "{base}"),
];

const POSIX_HOME: Scheme = &[
    ("stdlib", "{installed_base}/lib/python"),
    ("platstdlib", "{base}/lib/python"),
    ("purelib", "{base}/lib/python"),
    ("platlib", "{base}/lib/python"),
    ("include", "{installed_base}/include/python"),
    ("platinclude", "{installed_base}/include/python"),
    ("scripts", "{base}/bin"),
    ("data", "{base}"),
];

const NT: Scheme = &[
    ("stdlib", "{installed_base}/Lib"),
    ("platstdlib", "{base}/Lib"),
    ("purelib", "{base}/Lib/site-packages"),
    ("platlib", "{base}/Lib/site-packages"),
    ("include", "{installed_base}/Include"),
    ("platinclude", "{installed_base}/Include"),
    ("scripts", "{base}/Scripts"),
    ("data", "{base}"),
];

const NT_USER: Scheme = &[
    ("stdlib", "{userbase}/Python{py_version_nodot_plat}"),
    ("platstdlib", "{userbase}/Python{py_version_nodot_plat}"),
    (
        "purelib",
        "{userbase}/Python{py_version_nodot_plat}/site-packages",
    ),
    (
        "platlib",
        "{userbase}/Python{py_version_nodot_plat}/site-packages",
    ),
    (
        "include",
        "{userbase}/Python{py_version_nodot_plat}/Include",
    ),
    (
        "scripts",
        "{userbase}/Python{py_version_nodot_plat}/Scripts",
    ),
    ("data", "{userbase}"),
];

const POSIX_USER: Scheme = &[
    ("stdlib", "{userbase}/{platlibdir}/python{py_version_short}"),
    (
        "platstdlib",
        "{userbase}/{platlibdir}/python{py_version_short}",
    ),
    (
        "purelib",
        "{userbase}/lib/python{py_version_short}/site-packages",
    ),
    (
        "platlib",
        "{userbase}/lib/python{py_version_short}/site-packages",
    ),
    ("include", "{userbase}/include/python{py_version_short}"),
    ("scripts", "{userbase}/bin"),
    ("data", "{userbase}"),
];

const OSX_FRAMEWORK_USER: Scheme = &[
    ("stdlib", "{userbase}/lib/python"),
    ("platstdlib", "{userbase}/lib/python"),
    ("purelib", "{userbase}/lib/python/site-packages"),
    ("platlib", "{userbase}/lib/python/site-packages"),
    ("include", "{userbase}/include/python{py_version_short}"),
    ("scripts", "{userbase}/bin"),
    ("data", "{userbase}"),
];

// ---------------------------------------------------------------------------
// Interpreter plumbing
// ---------------------------------------------------------------------------

fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, pos)
}

fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

fn getitem(interp: &mut Interpreter, target: &Value, key: Value) -> Result<Value> {
    call_method(interp, target, "__getitem__", &[key])
}

fn contains(interp: &mut Interpreter, container: &Value, item: Value) -> Result<bool> {
    let found = call_method(interp, container, "__contains__", &[item])?;
    truthy(interp, &found)
}

fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    call_method(interp, &builtins, name, args)
}

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

/// `str(value)` as a Rust string (the `f"{value}"` of the source).
fn display(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_owned());
    }
    let shown = call_builtin(interp, "str", std::slice::from_ref(value))?;
    Ok(shown.as_str().unwrap_or_default().to_owned())
}

/// Run `body` as the `try:` of an `except <names>:` clause.  A matching error
/// is returned as `Ok(Err(exception))`, with the traceback frames recorded
/// while it unwound dropped (CPython's `except` clause leaves none behind); a
/// non-matching error propagates.
fn try_except<T>(
    interp: &mut Interpreter,
    names: &[&str],
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, Value>> {
    let saved = pyrust_core::clone_captured_error_frames();
    let mut error = match body(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    for name in names {
        let (hit, rebuilt) = error_is(interp, error, name)?;
        error = rebuilt;
        if let Some(exception) = hit {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            return Ok(Err(exception));
        }
    }
    Err(error)
}

/// `raise <error> from None`.
fn from_none(interp: &mut Interpreter, error: PyError) -> PyError {
    let Ok(exception) = interp.materialize_pyerror(error) else {
        return PyError::runtime("sysconfig: could not build exception".to_string());
    };
    let _ = interp.assign_attr(exception.clone(), "__cause__", Value::none());
    let _ = interp.assign_attr(
        exception.clone(),
        "__suppress_context__",
        Value::bool_(true),
    );
    PyError::raised(exception)
}

// --- module globals ----------------------------------------------------------

fn this_module(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("sysconfig")
}

/// A module global of `sysconfig`.
fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = this_module(interp)?;
    interp.get_attr(&module, name)
}

fn set_global(interp: &mut Interpreter, name: &str, value: Value) -> Result<()> {
    let module = this_module(interp)?;
    interp.assign_attr(module, name, value)
}

fn call_global(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let callee = global(interp, name)?;
    call_pos(interp, callee, args)
}

// --- `os`, `os.path`, `sys` --------------------------------------------------

fn sys_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    interp.get_attr(&sys, name)
}

/// `getattr(sys, name, None)`.
fn sys_attr_opt(interp: &mut Interpreter, name: &str) -> Result<Option<Value>> {
    let sys = interp.load_module("sys")?;
    get_attr_opt(interp, &sys, name)
}

/// `os.name`.
fn os_name(interp: &mut Interpreter) -> Result<String> {
    let os = interp.load_module("os")?;
    let name = interp.get_attr(&os, "name")?;
    display(interp, &name)
}

/// `sys.platform`.
fn sys_platform(interp: &mut Interpreter) -> Result<String> {
    let platform = sys_attr(interp, "platform")?;
    display(interp, &platform)
}

fn path_fn(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let path = interp.load_module("os.path")?;
    call_method(interp, &path, name, args)
}

fn path_join(interp: &mut Interpreter, parts: &[Value]) -> Result<Value> {
    path_fn(interp, "join", parts)
}

/// `os.environ.get(name)`.
fn env_get(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let os = interp.load_module("os")?;
    let environ = interp.get_attr(&os, "environ")?;
    call_method(interp, &environ, "get", &[Value::string(name)])
}

/// `name in os.environ`.
fn env_contains(interp: &mut Interpreter, name: &str) -> Result<bool> {
    let os = interp.load_module("os")?;
    let environ = interp.get_attr(&os, "environ")?;
    contains(interp, &environ, Value::string(name))
}

/// `realpath(path)` that returns `path` itself when it raises `OSError`
/// (`_safe_realpath`).
fn safe_realpath_value(interp: &mut Interpreter, path: &Value) -> Result<Value> {
    let resolved = try_except(interp, &["OSError"], |interp| {
        path_fn(interp, "realpath", std::slice::from_ref(path))
    })?;
    Ok(resolved.unwrap_or_else(|_| path.clone()))
}

/// The `f"{x}"` of a possibly non-`str` value as an owned string.
fn text_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    display(interp, value)
}

// ---------------------------------------------------------------------------
// Install schemes and per-module constants
// ---------------------------------------------------------------------------

fn scheme_dict(entries: Scheme) -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    for (key, template) in entries {
        dict.dict_insert(PyKey::str_from(key), Value::string(*template))?;
    }
    Ok(dict)
}

/// `_getuserbase()`.
fn user_base(interp: &mut Interpreter) -> Result<Value> {
    let env_base = env_get(interp, "PYTHONUSERBASE")?;
    if truthy(interp, &env_base)? {
        return Ok(env_base);
    }
    let platform = sys_platform(interp)?;
    // Emscripten, VxWorks, and WASI have no home directories.
    if matches!(platform.as_str(), "emscripten" | "vxworks" | "wasi") {
        return Ok(Value::none());
    }
    fn joinuser(interp: &mut Interpreter, parts: &[Value]) -> Result<Value> {
        let joined = path_join(interp, parts)?;
        path_fn(interp, "expanduser", &[joined])
    }
    if os_name(interp)? == "nt" {
        let appdata = env_get(interp, "APPDATA")?;
        let base = if truthy(interp, &appdata)? {
            appdata
        } else {
            Value::string("~")
        };
        return joinuser(interp, &[base, Value::string("Python")]);
    }
    if platform == "darwin" {
        let framework = sys_attr_opt(interp, "_framework")?.unwrap_or_else(|| Value::string(""));
        if truthy(interp, &framework)? {
            let version_info = sys_attr(interp, "version_info")?;
            let major = getitem(interp, &version_info, Value::int(0))?;
            let minor = getitem(interp, &version_info, Value::int(1))?;
            let version = format!("{}.{}", display(interp, &major)?, display(interp, &minor)?);
            return joinuser(
                interp,
                &[
                    Value::string("~"),
                    Value::string("Library"),
                    framework,
                    Value::string(version),
                ],
            );
        }
    }
    joinuser(interp, &[Value::string("~"), Value::string(".local")])
}

/// Whether `<project_base>/Modules/Setup[.local]` exists (the body of
/// `is_python_build`).
fn python_build_at(interp: &mut Interpreter, project_base: &Value) -> Result<bool> {
    for name in ["Setup", "Setup.local"] {
        let candidate = path_join(
            interp,
            &[
                project_base.clone(),
                Value::string("Modules"),
                Value::string(name),
            ],
        )?;
        let is_file = path_fn(interp, "isfile", &[candidate])?;
        if truthy(interp, &is_file)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_PROJECT_BASE`.
fn project_base(interp: &mut Interpreter, base_prefix: &str) -> Result<Value> {
    let executable = sys_attr(interp, "executable")?;
    let mut base = if truthy(interp, &executable)? {
        let real = safe_realpath_value(interp, &executable)?;
        path_fn(interp, "dirname", &[real])?
    } else {
        // `sys.executable` can be empty if argv[0] has been changed and Python
        // is unable to retrieve the real program name.
        let os = interp.load_module("os")?;
        let cwd = call_method(interp, &os, "getcwd", &[])?;
        safe_realpath_value(interp, &cwd)?
    };
    // In a virtual environment, `sys._home` gives us the target directory.
    if let Some(home) = sys_attr_opt(interp, "_home")?
        && truthy(interp, &home)?
    {
        base = home;
    }
    if os_name(interp)? == "nt" {
        // In a source build, the executable is in a subdirectory of the root
        // that we want (<root>\PCbuild\<platname>).
        let real_base = safe_realpath_value(interp, &base)?;
        let pcbuild =
            safe_realpath_value(interp, &Value::string(format!("{base_prefix}\\PCbuild")))?;
        if text_of(interp, &real_base)?.starts_with(&text_of(interp, &pcbuild)?) {
            base = Value::string(base_prefix);
        }
    }
    // Set for cross builds.
    if env_contains(interp, "_PYTHON_PROJECT_BASE")? {
        let value = env_get(interp, "_PYTHON_PROJECT_BASE")?;
        base = safe_realpath_value(interp, &value)?;
    }
    Ok(base)
}

/// `os.path.normpath(sys.<attr>)`.
fn normalized_sys_path(interp: &mut Interpreter, attr: &str) -> Result<Value> {
    let value = sys_attr(interp, attr)?;
    path_fn(interp, "normpath", &[value])
}

/// Define the module-level constants `Lib/sysconfig.py` computes at import
/// time and wire the imported modules (`os`, `sys`, `realpath`).
pub(crate) fn prepare_module(interp: &mut Interpreter, module: &Value) {
    if prepare_module_inner(interp, module).is_err() {
        // A failure here leaves the module partially populated; the functions
        // then report the missing global as an `AttributeError`.
        pyrust_core::reset_captured_error_frames();
    }
}

fn prepare_module_inner(interp: &mut Interpreter, module: &Value) -> Result<()> {
    let crate::value::ValueKind::PyModule(module_rc) = module.kind() else {
        return Ok(());
    };
    let set = |name: &str, value: Value| {
        module_rc.borrow_mut().insert_attr(name.to_string(), value);
    };

    let os = interp.load_module("os")?;
    let sys = interp.load_module("sys")?;
    let os_path = interp.load_module("os.path")?;
    let realpath = interp.get_attr(&os_path, "realpath")?;
    set("os", os);
    set("sys", sys);
    set("realpath", realpath);

    let on_nt = os_name(interp)? == "nt";

    // `_ALWAYS_STR`
    let always_str = call_builtin(
        interp,
        "set",
        &[Value::list(vec![Value::string("MACOSX_DEPLOYMENT_TARGET")])],
    )?;
    set("_ALWAYS_STR", always_str);

    // `_getuserbase()` / `_HAS_USER_BASE`
    let user_base_value = user_base(interp)?;
    let has_user_base = !user_base_value.is_none();

    // `_PY_VERSION*`, prefixes
    let version_info = sys_attr(interp, "version_info")?;
    let mut parts = Vec::new();
    for index in 0..3 {
        let item = getitem(interp, &version_info, Value::int(index))?;
        parts.push(display(interp, &item)?);
    }
    set("_PY_VERSION", Value::string(parts.join(".")));
    set(
        "_PY_VERSION_SHORT",
        Value::string(format!("{}.{}", parts[0], parts[1])),
    );
    set(
        "_PY_VERSION_SHORT_NO_DOT",
        Value::string(format!("{}{}", parts[0], parts[1])),
    );
    let prefix = normalized_sys_path(interp, "prefix")?;
    let base_prefix = normalized_sys_path(interp, "base_prefix")?;
    let exec_prefix = normalized_sys_path(interp, "exec_prefix")?;
    let base_exec_prefix = normalized_sys_path(interp, "base_exec_prefix")?;
    let base_prefix_text = text_of(interp, &base_prefix)?;
    set("_PREFIX", prefix);
    set("_BASE_PREFIX", base_prefix);
    set("_EXEC_PREFIX", exec_prefix);
    set("_BASE_EXEC_PREFIX", base_exec_prefix);
    set("_CONFIG_VARS", Value::none());
    set("_CONFIG_VARS_INITIALIZED", Value::bool_(false));
    set("_USER_BASE", Value::none());
    set("_HAS_USER_BASE", Value::bool_(has_user_base));
    set("_SCHEME_KEYS", {
        Value::tuple(SCHEME_KEYS.iter().map(|k| Value::string(*k)).collect())
    });

    // Regexes needed for parsing Makefile (and similar syntaxes).
    set(
        "_variable_rx",
        Value::string(r"([a-zA-Z][a-zA-Z0-9_]+)\s*=\s*(.*)"),
    );
    set(
        "_findvar1_rx",
        Value::string(r"\$\(([A-Za-z][A-Za-z0-9_]*)\)"),
    );
    set(
        "_findvar2_rx",
        Value::string(r"\${([A-Za-z][A-Za-z0-9_]*)}"),
    );

    // `_PROJECT_BASE`
    let sys_home = sys_attr_opt(interp, "_home")?.unwrap_or_else(Value::none);
    let project = project_base(interp, &base_prefix_text)?;
    set("_sys_home", sys_home);
    set("_PROJECT_BASE", project.clone());

    // `_PYTHON_BUILD`
    let python_build = python_build_at(interp, &project)?;
    set("_PYTHON_BUILD", Value::bool_(python_build));

    // `_INSTALL_SCHEMES`
    let posix_prefix = scheme_dict(POSIX_PREFIX)?;
    let posix_home = scheme_dict(POSIX_HOME)?;
    let nt = scheme_dict(NT)?;
    let posix_venv = scheme_dict(POSIX_PREFIX)?;
    let nt_venv = scheme_dict(NT)?;
    let schemes = Value::dict(PyDict::default());
    schemes.dict_insert(PyKey::str_from("posix_prefix"), posix_prefix.clone())?;
    schemes.dict_insert(PyKey::str_from("posix_home"), posix_home.clone())?;
    schemes.dict_insert(PyKey::str_from("nt"), nt)?;
    schemes.dict_insert(PyKey::str_from("posix_venv"), posix_venv.clone())?;
    schemes.dict_insert(PyKey::str_from("nt_venv"), nt_venv.clone())?;
    // For the OS-native venv scheme, we essentially provide an alias.
    let venv = if on_nt { nt_venv } else { posix_venv };
    schemes.dict_insert(PyKey::str_from("venv"), venv)?;
    if has_user_base {
        schemes.dict_insert(PyKey::str_from("nt_user"), scheme_dict(NT_USER)?)?;
        schemes.dict_insert(PyKey::str_from("posix_user"), scheme_dict(POSIX_USER)?)?;
        schemes.dict_insert(
            PyKey::str_from("osx_framework_user"),
            scheme_dict(OSX_FRAMEWORK_USER)?,
        )?;
    }
    if python_build {
        for scheme in [&posix_prefix, &posix_home] {
            // On POSIX-y platforms, Python will build from .h files in
            // 'headers' (only added to the scheme when building CPython) and
            // install .h files to 'include'.
            let include = getitem(interp, scheme, Value::string("include"))?;
            scheme.dict_insert(PyKey::str_from("headers"), include)?;
            scheme.dict_insert(
                PyKey::str_from("include"),
                Value::string("{srcdir}/Include"),
            )?;
            scheme.dict_insert(
                PyKey::str_from("platinclude"),
                Value::string("{projectbase}/."),
            )?;
        }
    }
    set("_INSTALL_SCHEMES", schemes);
    Ok(())
}

// ---------------------------------------------------------------------------
// `str.format` plumbing for `_subst_vars`
// ---------------------------------------------------------------------------

/// `**mapping` as keyword arguments.
fn mapping_kwargs(interp: &mut Interpreter, mapping: &Value) -> Result<Vec<ExpandedCallArg>> {
    let keys_view = call_method(interp, mapping, "keys", &[])?;
    let keys = interp.collect_iterable(&keys_view)?;
    let mut kwargs = Vec::with_capacity(keys.len());
    for key in keys {
        let Some(name) = key.as_str().map(str::to_owned) else {
            return Err(type_error("keywords must be strings"));
        };
        let value = getitem(interp, mapping, key)?;
        kwargs.push(ExpandedCallArg {
            name: Some(name),
            value,
        });
    }
    Ok(kwargs)
}

/// `s.format(**mapping)`.
fn format_with(interp: &mut Interpreter, s: &Value, mapping: &Value) -> Result<Value> {
    let format = interp.get_attr(s, "format")?;
    let kwargs = mapping_kwargs(interp, mapping)?;
    interp.call_function_expanded(format, &kwargs)
}

/// `_subst_vars(s, local_vars)`.
fn subst_vars(interp: &mut Interpreter, s: &Value, local_vars: &Value) -> Result<Value> {
    match try_except(interp, &["KeyError"], |interp| {
        format_with(interp, s, local_vars)
    })? {
        Ok(value) => Ok(value),
        Err(var) => {
            let os = interp.load_module("os")?;
            let environ = interp.get_attr(&os, "environ")?;
            match try_except(interp, &["KeyError"], |interp| {
                format_with(interp, s, &environ)
            })? {
                Ok(value) => Ok(value),
                Err(_) => {
                    let shown = display(interp, &var)?;
                    Err(from_none(
                        interp,
                        PyError::attribute_error(shown, None, None),
                    ))
                }
            }
        }
    }
}

/// `_extend_dict(target_dict, other_dict)`.
fn extend_dict(interp: &mut Interpreter, target: &Value, other: &Value) -> Result<()> {
    let items_view = call_method(interp, other, "items", &[])?;
    let items = interp.collect_iterable(&items_view)?;
    for item in items {
        let pair = interp.collect_iterable(&item)?;
        let [key, value] = <[Value; 2]>::try_from(pair)
            .map_err(|_| PyError::named("ValueError", "not enough values to unpack"))?;
        if contains(interp, target, key.clone())? {
            continue;
        }
        call_method(interp, target, "__setitem__", &[key, value])?;
    }
    Ok(())
}

/// `_expand_vars(scheme, vars)`.
fn expand_vars(interp: &mut Interpreter, scheme: &Value, vars: Value) -> Result<Value> {
    let res = Value::dict(PyDict::default());
    let mut vars = if vars.is_none() {
        Value::dict(PyDict::default())
    } else {
        vars
    };
    let config_vars = call_global(interp, "get_config_vars", &[])?;
    let extend = global(interp, "_extend_dict")?;
    call_pos(interp, extend, &[vars.clone(), config_vars])?;
    let name = os_name(interp)?;
    if name == "nt" {
        // On Windows we want to substitute 'lib' for schemes rather than the
        // native value (without modifying vars, in case it was passed in).
        let override_vars = Value::dict(PyDict::default());
        override_vars.dict_insert(PyKey::str_from("platlibdir"), Value::string("lib"))?;
        vars = interp.eval_binary(vars, BinaryOp::BitOr, override_vars)?;
    }
    let all_schemes = global(interp, "_INSTALL_SCHEMES")?;
    let templates = getitem(interp, &all_schemes, scheme.clone())?;
    let items_view = call_method(interp, &templates, "items", &[])?;
    let items = interp.collect_iterable(&items_view)?;
    for item in items {
        let pair = interp.collect_iterable(&item)?;
        let [key, mut value] = <[Value; 2]>::try_from(pair)
            .map_err(|_| PyError::named("ValueError", "not enough values to unpack"))?;
        if name == "posix" || name == "nt" {
            value = path_fn(interp, "expanduser", &[value])?;
        }
        let subst = global(interp, "_subst_vars")?;
        let substituted = call_pos(interp, subst, &[value, vars.clone()])?;
        let normalized = path_fn(interp, "normpath", &[substituted])?;
        call_method(interp, &res, "__setitem__", &[key, normalized])?;
    }
    Ok(res)
}

// ---------------------------------------------------------------------------
// Configuration variables
// ---------------------------------------------------------------------------

fn set_var(vars: &Value, name: &str, value: Value) -> Result<()> {
    vars.dict_insert(PyKey::str_from(name), value)?;
    Ok(())
}

/// `_init_non_posix(vars)`: set basic install directories on NT.
fn init_non_posix(interp: &mut Interpreter, vars: &Value) -> Result<()> {
    set_var(
        vars,
        "LIBDEST",
        call_global(interp, "get_path", &[Value::string("stdlib")])?,
    )?;
    set_var(
        vars,
        "BINLIBDEST",
        call_global(interp, "get_path", &[Value::string("platstdlib")])?,
    )?;
    set_var(
        vars,
        "INCLUDEPY",
        call_global(interp, "get_path", &[Value::string("include")])?,
    )?;
    // GH-99201: `_imp.extension_suffixes` may be empty when
    // HAVE_DYNAMIC_LOADING is not set; in that case EXT_SUFFIX is not set.
    if let Some(suffix) = ext_suffix() {
        set_var(vars, "EXT_SUFFIX", Value::string(suffix))?;
    }
    set_var(vars, "EXE", Value::string(".exe"))?;
    let short_no_dot = global(interp, "_PY_VERSION_SHORT_NO_DOT")?;
    set_var(vars, "VERSION", short_no_dot)?;
    set_var(vars, "BINDIR", bin_dir(interp)?)?;
    set_var(vars, "TZPATH", Value::string(""))?;
    Ok(())
}

/// `_imp.extension_suffixes()[0]`, if there is one: the suffix this target's
/// extension modules carry (`.cp312-win_amd64.pyd`, `.cpython-312-x86_64-linux-gnu.so`).
fn ext_suffix() -> Option<&'static str> {
    crate::builtin_modules::importlib_machinery::extension_suffix_names()
        .first()
        .copied()
}

/// `os.path.dirname(_safe_realpath(sys.executable))`.
fn bin_dir(interp: &mut Interpreter) -> Result<Value> {
    let executable = sys_attr(interp, "executable")?;
    let real = call_global(interp, "_safe_realpath", &[executable])?;
    path_fn(interp, "dirname", &[real])
}

/// PyRust has no build-time `_sysconfigdata`; fill in the build variables it
/// can answer on POSIX in its place.
fn init_posix(interp: &mut Interpreter, vars: &Value) -> Result<()> {
    set_var(
        vars,
        "LIBDEST",
        call_global(interp, "get_path", &[Value::string("stdlib")])?,
    )?;
    set_var(
        vars,
        "BINLIBDEST",
        call_global(interp, "get_path", &[Value::string("platstdlib")])?,
    )?;
    set_var(
        vars,
        "INCLUDEPY",
        call_global(interp, "get_path", &[Value::string("include")])?,
    )?;
    set_var(vars, "BINDIR", bin_dir(interp)?)?;
    set_var(vars, "TZPATH", Value::string(""))?;
    let suffix = ext_suffix().unwrap_or(".so");
    set_var(vars, "EXT_SUFFIX", Value::string(suffix))?;
    set_var(vars, "SHLIB_SUFFIX", Value::string(".so"))?;
    // `SOABI` is the extension suffix without the leading dot and `.so`
    // (`cpython-312-x86_64-linux-gnu`); targets whose first suffix carries no
    // ABI tag fall back to the interpreter's cache tag.
    let soabi = match suffix
        .strip_prefix('.')
        .and_then(|tag| tag.strip_suffix(".so"))
        .filter(|tag| tag.starts_with("cpython-"))
    {
        Some(tag) => Value::string(tag),
        None => {
            let implementation = sys_attr(interp, "implementation")?;
            get_attr_opt(interp, &implementation, "cache_tag")?
                .unwrap_or_else(|| Value::string("cpython-312"))
        }
    };
    set_var(vars, "SOABI", soabi)?;
    set_var(vars, "EXE", Value::string(""))?;
    let short = global(interp, "_PY_VERSION_SHORT")?;
    set_var(vars, "VERSION", short)?;
    Ok(())
}

/// `_init_config_vars()`.
fn init_config_vars(interp: &mut Interpreter) -> Result<()> {
    let vars = Value::dict(PyDict::default());
    set_global(interp, "_CONFIG_VARS", vars.clone())?;
    // Normalized versions of prefix and exec_prefix are handy to have; in
    // fact, these are the standard versions used most places in the Distutils.
    let prefix = global(interp, "_PREFIX")?;
    set_var(&vars, "prefix", prefix.clone())?;
    let exec_prefix = global(interp, "_EXEC_PREFIX")?;
    set_var(&vars, "exec_prefix", exec_prefix.clone())?;
    let py_version = global(interp, "_PY_VERSION")?;
    set_var(&vars, "py_version", py_version)?;
    let short = global(interp, "_PY_VERSION_SHORT")?;
    set_var(&vars, "py_version_short", short)?;
    let nodot = global(interp, "_PY_VERSION_SHORT_NO_DOT")?;
    set_var(&vars, "py_version_nodot", nodot)?;
    let base_prefix = global(interp, "_BASE_PREFIX")?;
    set_var(&vars, "installed_base", base_prefix)?;
    set_var(&vars, "base", prefix)?;
    let base_exec_prefix = global(interp, "_BASE_EXEC_PREFIX")?;
    set_var(&vars, "installed_platbase", base_exec_prefix)?;
    set_var(&vars, "platbase", exec_prefix)?;
    let project = global(interp, "_PROJECT_BASE")?;
    set_var(&vars, "projectbase", project.clone())?;
    let platlibdir = sys_attr(interp, "platlibdir")?;
    set_var(&vars, "platlibdir", platlibdir)?;
    // `sys.abiflags` may not be defined on all platforms.
    let abiflags = sys_attr_opt(interp, "abiflags")?.unwrap_or_else(|| Value::string(""));
    set_var(&vars, "abiflags", abiflags)?;
    let nodot_plat = match sys_attr_opt(interp, "winver")? {
        Some(winver) => call_method(
            interp,
            &winver,
            "replace",
            &[Value::string("."), Value::string("")],
        )?,
        None => Value::string(""),
    };
    set_var(&vars, "py_version_nodot_plat", nodot_plat)?;

    let name = os_name(interp)?;
    if name == "nt" {
        let init = global(interp, "_init_non_posix")?;
        call_pos(interp, init, std::slice::from_ref(&vars))?;
        let vpath = sys_attr_opt(interp, "_vpath")?.unwrap_or_else(|| Value::string(""));
        set_var(&vars, "VPATH", vpath)?;
    }
    if name == "posix" {
        let init = global(interp, "_init_posix")?;
        call_pos(interp, init, std::slice::from_ref(&vars))?;
    }
    let has_user_base = global(interp, "_HAS_USER_BASE")?;
    if truthy(interp, &has_user_base)? {
        // Setting 'userbase' is done below the call to the init function to
        // enable using 'get_config_var' in the init-function.
        let userbase = call_global(interp, "_getuserbase", &[])?;
        set_var(&vars, "userbase", userbase)?;
    }

    // Always convert srcdir to an absolute path.
    let mut srcdir = call_method(interp, &vars, "get", &[Value::string("srcdir"), project])?;
    if name == "posix" {
        let makefile = call_global(interp, "get_makefile_filename", &[])?;
        let makefile_dir = path_fn(interp, "dirname", &[makefile])?;
        let python_build = global(interp, "_PYTHON_BUILD")?;
        srcdir = if truthy(interp, &python_build)? {
            // If srcdir is a relative path (typically '.' or '..') then it
            // should be interpreted relative to the directory containing
            // Makefile.
            path_join(interp, &[makefile_dir, srcdir])?
        } else {
            // srcdir is not meaningful since the installation is spread about
            // the filesystem.  We choose the directory containing the
            // Makefile since we know it exists.
            makefile_dir
        };
    }
    let real = call_global(interp, "_safe_realpath", &[srcdir])?;
    set_var(&vars, "srcdir", real)?;
    set_global(interp, "_CONFIG_VARS_INITIALIZED", Value::bool_(true))
}

/// `get_config_vars(*args)`.
fn config_vars(interp: &mut Interpreter, names: &[Value]) -> Result<Value> {
    // Avoid claiming the lock once initialization is complete.
    let initialized = global(interp, "_CONFIG_VARS_INITIALIZED")?;
    if !truthy(interp, &initialized)? {
        // Test `_CONFIG_VARS` rather than `_CONFIG_VARS_INITIALIZED`, to
        // ensure that recursive calls to get_config_vars() don't re-enter
        // `_init_config_vars()`.
        let current = global(interp, "_CONFIG_VARS")?;
        if current.is_none() {
            call_global(interp, "_init_config_vars", &[])?;
        }
    }
    let current = global(interp, "_CONFIG_VARS")?;
    if names.is_empty() {
        return Ok(current);
    }
    let mut values = Vec::with_capacity(names.len());
    for name in names {
        values.push(call_method(
            interp,
            &current,
            "get",
            std::slice::from_ref(name),
        )?);
    }
    Ok(Value::list(values))
}

// ---------------------------------------------------------------------------
// `get_platform`
// ---------------------------------------------------------------------------

/// The leading run of digits and dots (`re.match(r'[\d.]+', release)`).
fn leading_version(release: &str) -> &str {
    let end = release
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.'))
        .map_or(release.len(), |(i, _)| i);
    &release[..end]
}

/// macOS release for a Darwin kernel `release` (`24.1.0` -> `15.0`).
fn macos_release(release: &str) -> String {
    let major = release.split('.').next().unwrap_or_default();
    match major.parse::<i64>() {
        Ok(major) if major >= 20 => format!("{}.0", major - 9),
        Ok(major) if major >= 4 => format!("10.{}", major - 4),
        _ => release.to_string(),
    }
}

fn platform_tag(interp: &mut Interpreter) -> Result<Value> {
    let name = os_name(interp)?;
    if name == "nt" {
        // CPython inspects `sys.version` for the architecture; the host
        // architecture is what that string reports.
        return Ok(match std::env::consts::ARCH {
            "x86_64" => Value::string("win-amd64"),
            "arm" => Value::string("win-arm32"),
            "aarch64" => Value::string("win-arm64"),
            _ => sys_attr(interp, "platform")?,
        });
    }
    let os = interp.load_module("os")?;
    if name != "posix" || get_attr_opt(interp, &os, "uname")?.is_none() {
        // XXX what about the architecture? NT is Intel or Alpha
        return sys_attr(interp, "platform");
    }
    // Set for cross builds explicitly.
    if env_contains(interp, "_PYTHON_HOST_PLATFORM")? {
        let environ = interp.get_attr(&os, "environ")?;
        return getitem(interp, &environ, Value::string("_PYTHON_HOST_PLATFORM"));
    }
    // Try to distinguish various flavours of Unix.
    let uname = call_method(interp, &os, "uname", &[])?;
    let fields = interp.collect_iterable(&uname)?;
    let field = |interp: &mut Interpreter, index: usize| -> Result<String> {
        match fields.get(index) {
            Some(value) => display(interp, value),
            None => Ok(String::new()),
        }
    };
    let sysname = field(interp, 0)?;
    let mut release = field(interp, 2)?;
    let machine = field(interp, 4)?;

    // Convert the OS name to lowercase, remove '/' characters, and translate
    // spaces (for "Power Macintosh").
    let mut osname = sysname.to_lowercase().replace('/', "");
    let mut machine = machine.replace(' ', "_").replace('/', "-");

    if osname.starts_with("linux") {
        // At least on Linux/Intel, 'machine' is the processor -- i386, etc.
        return Ok(Value::string(format!("{osname}-{machine}")));
    } else if osname.starts_with("sunos") {
        if release.chars().next().is_some_and(|c| c >= '5') {
            // SunOS 5 == Solaris 2
            osname = "solaris".to_string();
            let major = release
                .chars()
                .next()
                .and_then(|c| c.to_digit(10))
                .unwrap_or(0);
            let rest: String = release.chars().skip(2).collect();
            release = format!("{}.{rest}", i64::from(major) - 3);
            // We can't use "platform.architecture()[0]" because of a
            // bootstrap problem.
            let maxsize = sys_attr(interp, "maxsize")?;
            let bitness = if maxsize.as_int() == Some(i64::MAX) {
                "64bit"
            } else {
                "32bit"
            };
            machine = format!("{machine}.{bitness}");
        }
        // fall through to standard osname-release-machine representation
    } else if osname.starts_with("cygwin") {
        osname = "cygwin".to_string();
        let version = leading_version(&release);
        if !version.is_empty() {
            release = version.to_string();
        }
    } else if osname.starts_with("darwin") {
        return Ok(Value::string(format!(
            "macosx-{}-{machine}",
            macos_release(&release)
        )));
    }
    Ok(Value::string(format!("{osname}-{release}-{machine}")))
}

// ---------------------------------------------------------------------------
// `parse_config_h`, `expand_makefile_vars`
// ---------------------------------------------------------------------------

/// `[A-Z][A-Za-z0-9_]+` at the start of `text`: the matched name and the rest.
fn macro_name(text: &str) -> Option<(&str, &str)> {
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    if !first.is_ascii_uppercase() {
        return None;
    }
    let end = chars
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
        .map_or(text.len(), |(i, _)| i);
    if end < 2 {
        return None;
    }
    Some((&text[..end], &text[end..]))
}

enum ConfigLine<'a> {
    Define(&'a str, &'a str),
    Undef(&'a str),
}

/// `define_rx.match(line)` / `undef_rx.match(line)`.
fn match_config_line(line: &str) -> Option<ConfigLine<'_>> {
    if let Some(rest) = line.strip_prefix("#define ") {
        let (name, rest) = macro_name(rest)?;
        let rest = rest.strip_prefix(' ')?;
        // `(.*)\n`: the value runs up to the first newline.
        let newline = rest.find('\n')?;
        return Some(ConfigLine::Define(name, &rest[..newline]));
    }
    if let Some(rest) = line.strip_prefix("/* #undef ") {
        let (name, rest) = macro_name(rest)?;
        if rest.starts_with(" */\n") {
            return Some(ConfigLine::Undef(name));
        }
    }
    None
}

fn parse_config_h_impl(interp: &mut Interpreter, fp: &Value, vars: Value) -> Result<Value> {
    let vars = if vars.is_none() {
        Value::dict(PyDict::default())
    } else {
        vars
    };
    loop {
        let line = call_method(interp, fp, "readline", &[])?;
        if !truthy(interp, &line)? {
            break;
        }
        let Some(text) = line.as_str().map(str::to_owned) else {
            return Err(type_error(
                "cannot use a string pattern on a bytes-like object",
            ));
        };
        match match_config_line(&text) {
            Some(ConfigLine::Define(name, value)) => {
                let always_str = global(interp, "_ALWAYS_STR")?;
                let mut parsed = Value::string(value);
                let name_value = Value::string(name);
                if !contains(interp, &always_str, name_value.clone())?
                    && let Ok(number) = try_except(interp, &["ValueError"], |interp| {
                        call_builtin(interp, "int", std::slice::from_ref(&parsed))
                    })?
                {
                    parsed = number;
                }
                call_method(interp, &vars, "__setitem__", &[name_value, parsed])?;
            }
            Some(ConfigLine::Undef(name)) => {
                call_method(
                    interp,
                    &vars,
                    "__setitem__",
                    &[Value::string(name), Value::int(0)],
                )?;
            }
            None => {}
        }
    }
    Ok(vars)
}

/// The leftmost `$(name)` (or, failing that, `${name}`) in `s`, as
/// `(start, end, name)` byte offsets (`_findvar1_rx` / `_findvar2_rx`).
fn find_makefile_var(s: &str) -> Option<(usize, usize, &str)> {
    fn find<'a>(s: &'a str, open: &str, close: char) -> Option<(usize, usize, &'a str)> {
        let mut from = 0;
        while let Some(offset) = s[from..].find(open) {
            let start = from + offset;
            let name_start = start + open.len();
            let rest = &s[name_start..];
            let mut chars = rest.char_indices();
            if let Some((_, first)) = chars.next()
                && first.is_ascii_alphabetic()
            {
                let name_len = chars
                    .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
                    .map_or(rest.len(), |(i, _)| i);
                if rest[name_len..].starts_with(close) {
                    let end = name_start + name_len + close.len_utf8();
                    return Some((start, end, &rest[..name_len]));
                }
            }
            from = start + 1;
        }
        None
    }
    find(s, "$(", ')').or_else(|| find(s, "${", '}'))
}

fn expand_makefile_vars_impl(interp: &mut Interpreter, s: Value, vars: &Value) -> Result<Value> {
    let mut current = s;
    loop {
        let Some(text) = current.as_str().map(str::to_owned) else {
            let type_name = call_builtin(interp, "type", std::slice::from_ref(&current))?;
            let shown = interp.get_attr(&type_name, "__name__")?;
            let shown = display(interp, &shown)?;
            return Err(type_error(format!(
                "expected string or bytes-like object, got '{shown}'"
            )));
        };
        let Some((beg, end, name)) = find_makefile_var(&text) else {
            return Ok(current);
        };
        let found = call_method(interp, vars, "get", &[Value::string(name)])?;
        let left = interp.eval_binary(Value::string(&text[..beg]), BinaryOp::Add, found)?;
        current = interp.eval_binary(left, BinaryOp::Add, Value::string(&text[end..]))?;
    }
}

// ---------------------------------------------------------------------------
// Public-function helpers
// ---------------------------------------------------------------------------

fn all_list() -> Value {
    Value::list(ALL.iter().map(|name| Value::string(*name)).collect())
}

fn kwargs_error(name: &str, args: &[ExpandedCallArg]) -> Result<()> {
    for arg in args {
        if let Some(keyword) = &arg.name {
            return Err(type_error(format!(
                "{name}() got an unexpected keyword argument '{keyword}'"
            )));
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
    }

    fn get_makefile_filename(args) -> Result<Value> {
        bind(&SIG_NOARGS_MAKEFILE, args)?;
        let python_build = global(_interp, "_PYTHON_BUILD")?;
        if truthy(_interp, &python_build)? {
            let project = global(_interp, "_PROJECT_BASE")?;
            return path_join(_interp, &[project, Value::string("Makefile")]);
        }
        let short = global(_interp, "_PY_VERSION_SHORT")?;
        let short = display(_interp, &short)?;
        // Windows builds have no `sys.abiflags` in CPython.
        let abiflags = if cfg!(windows) { None } else { sys_attr_opt(_interp, "abiflags")? };
        let mut config_dir_name = match abiflags {
            Some(flags) => format!("config-{short}{}", display(_interp, &flags)?),
            None => "config".to_string(),
        };
        let implementation = sys_attr(_interp, "implementation")?;
        if let Some(multiarch) = get_attr_opt(_interp, &implementation, "_multiarch")? {
            config_dir_name.push('-');
            config_dir_name.push_str(&display(_interp, &multiarch)?);
        }
        let stdlib = call_global(_interp, "get_path", &[Value::string("stdlib")])?;
        path_join(
            _interp,
            &[stdlib, Value::string(config_dir_name), Value::string("Makefile")],
        )
    }

    fn parse_config_h(args) -> Result<Value> {
        let mut b = bind(&SIG_PARSE_CONFIG_H, args)?;
        let fp = b.take_or_none(0);
        let vars = b.take_or_none(1);
        parse_config_h_impl(_interp, &fp, vars)
    }

    fn get_config_h_filename(args) -> Result<Value> {
        bind(&SIG_NOARGS_CONFIG_H, args)?;
        let python_build = global(_interp, "_PYTHON_BUILD")?;
        let inc_dir = if truthy(_interp, &python_build)? {
            let project = global(_interp, "_PROJECT_BASE")?;
            if os_name(_interp)? == "nt" {
                path_join(_interp, &[project, Value::string("PC")])?
            } else {
                project
            }
        } else {
            call_global(_interp, "get_path", &[Value::string("platinclude")])?
        };
        path_join(_interp, &[inc_dir, Value::string("pyconfig.h")])
    }

    fn get_scheme_names(args) -> Result<Value> {
        bind(&SIG_NOARGS_SCHEMES, args)?;
        let schemes = global(_interp, "_INSTALL_SCHEMES")?;
        let sorted = call_builtin(_interp, "sorted", &[schemes])?;
        call_builtin(_interp, "tuple", &[sorted])
    }

    fn get_path_names(args) -> Result<Value> {
        bind(&SIG_NOARGS_PATH_NAMES, args)?;
        global(_interp, "_SCHEME_KEYS")
    }

    fn get_paths(args) -> Result<Value> {
        let mut b = bind(&SIG_GET_PATHS, args)?;
        let scheme = match b.take(0) {
            Some(scheme) => scheme,
            None => call_global(_interp, "get_default_scheme", &[])?,
        };
        let vars = b.take_or_none(1);
        let expand = b.take_or(2, || Value::bool_(true));
        if truthy(_interp, &expand)? {
            let expand_vars = global(_interp, "_expand_vars")?;
            call_pos(_interp, expand_vars, &[scheme, vars])
        } else {
            let schemes = global(_interp, "_INSTALL_SCHEMES")?;
            getitem(_interp, &schemes, scheme)
        }
    }

    fn get_path(args) -> Result<Value> {
        let mut b = bind(&SIG_GET_PATH, args)?;
        let name = b.take_or_none(0);
        let scheme = match b.take(1) {
            Some(scheme) => scheme,
            None => call_global(_interp, "get_default_scheme", &[])?,
        };
        let vars = b.take_or_none(2);
        let expand = b.take_or(3, || Value::bool_(true));
        let paths = call_global(_interp, "get_paths", &[scheme, vars, expand])?;
        getitem(_interp, &paths, name)
    }

    fn get_config_vars(args) -> Result<Value> {
        kwargs_error("get_config_vars", args)?;
        let names: Vec<Value> = args.iter().map(|a| a.value.clone()).collect();
        config_vars(_interp, &names)
    }

    fn get_config_var(args) -> Result<Value> {
        let mut b = bind(&SIG_GET_CONFIG_VAR, args)?;
        let name = b.take_or_none(0);
        let vars = call_global(_interp, "get_config_vars", &[])?;
        call_method(_interp, &vars, "get", &[name])
    }

    fn get_platform(args) -> Result<Value> {
        bind(&SIG_NOARGS_PLATFORM, args)?;
        platform_tag(_interp)
    }

    fn get_python_version(args) -> Result<Value> {
        bind(&SIG_NOARGS_VERSION, args)?;
        global(_interp, "_PY_VERSION_SHORT")
    }

    fn get_preferred_scheme(args) -> Result<Value> {
        let mut b = bind(&SIG_PREFERRED_SCHEME, args)?;
        let key = b.take_or_none(0);
        let is_prefix = _interp.eval_binary(key.clone(), BinaryOp::Eq, Value::string("prefix"))?;
        if truthy(_interp, &is_prefix)? {
            let prefix = sys_attr(_interp, "prefix")?;
            let base_prefix = sys_attr(_interp, "base_prefix")?;
            let differs = _interp.eval_binary(prefix, BinaryOp::Ne, base_prefix)?;
            if truthy(_interp, &differs)? {
                return Ok(Value::string("venv"));
            }
        }
        let preferred = call_global(_interp, "_get_preferred_schemes", &[])?;
        let scheme = getitem(_interp, &preferred, key.clone())?;
        let schemes = global(_interp, "_INSTALL_SCHEMES")?;
        if !contains(_interp, &schemes, scheme.clone())? {
            let key_repr = call_builtin(_interp, "repr", &[key])?;
            let scheme_repr = call_builtin(_interp, "repr", &[scheme])?;
            return Err(PyError::named(
                "ValueError",
                format!(
                    "{} returned {}, which is not a valid scheme on this platform",
                    display(_interp, &key_repr)?,
                    display(_interp, &scheme_repr)?
                ),
            ));
        }
        Ok(scheme)
    }

    fn get_default_scheme(args) -> Result<Value> {
        bind(&SIG_NOARGS_DEFAULT, args)?;
        call_global(_interp, "get_preferred_scheme", &[Value::string("prefix")])
    }

    fn is_python_build(args) -> Result<Value> {
        let mut b = bind(&SIG_IS_PYTHON_BUILD, args)?;
        let check_home = b.take_or_none(0);
        if !check_home.is_none() {
            let warnings = _interp.load_module("warnings")?;
            let warn = _interp.get_attr(&warnings, "warn")?;
            let builtins = _interp.load_module("builtins")?;
            let category = _interp.get_attr(&builtins, "DeprecationWarning")?;
            _interp.call_function_expanded(
                warn,
                &[
                    ExpandedCallArg {
                        name: None,
                        value: Value::string("check_home argument is deprecated and ignored."),
                    },
                    ExpandedCallArg { name: None, value: category },
                    ExpandedCallArg {
                        name: Some("stacklevel".to_string()),
                        value: Value::int(2),
                    },
                ],
            )?;
        }
        let project = global(_interp, "_PROJECT_BASE")?;
        Ok(Value::bool_(python_build_at(_interp, &project)?))
    }

    fn expand_makefile_vars(args) -> Result<Value> {
        let mut b = bind(&SIG_EXPAND_MAKEFILE, args)?;
        let s = b.take_or_none(0);
        let vars = b.take_or_none(1);
        expand_makefile_vars_impl(_interp, s, &vars)
    }

    fn _getuserbase(args) -> Result<Value> {
        bind(&SIG_NOARGS_USERBASE, args)?;
        user_base(_interp)
    }

    fn _get_preferred_schemes(args) -> Result<Value> {
        bind(&SIG_NOARGS_PREFERRED_SCHEMES, args)?;
        let on_nt = os_name(_interp)? == "nt";
        let framework = if sys_platform(_interp)? == "darwin" {
            sys_attr_opt(_interp, "_framework")?.unwrap_or_else(|| Value::string(""))
        } else {
            Value::string("")
        };
        let (prefix, user) = if on_nt {
            ("nt", "nt_user")
        } else if truthy(_interp, &framework)? {
            ("posix_prefix", "osx_framework_user")
        } else {
            ("posix_prefix", "posix_user")
        };
        let home = "posix_home";
        let schemes = Value::dict(PyDict::default());
        schemes.dict_insert(PyKey::str_from("prefix"), Value::string(prefix))?;
        schemes.dict_insert(PyKey::str_from("home"), Value::string(home))?;
        schemes.dict_insert(PyKey::str_from("user"), Value::string(user))?;
        Ok(schemes)
    }

    fn _safe_realpath(args) -> Result<Value> {
        let mut b = bind(&SIG_SAFE_REALPATH, args)?;
        let path = b.take_or_none(0);
        safe_realpath_value(_interp, &path)
    }

    fn _subst_vars(args) -> Result<Value> {
        let mut b = bind(&SIG_SUBST_VARS, args)?;
        let s = b.take_or_none(0);
        let local_vars = b.take_or_none(1);
        subst_vars(_interp, &s, &local_vars)
    }

    fn _extend_dict(args) -> Result<Value> {
        let mut b = bind(&SIG_EXTEND_DICT, args)?;
        let target = b.take_or_none(0);
        let other = b.take_or_none(1);
        extend_dict(_interp, &target, &other)?;
        Ok(Value::none())
    }

    fn _expand_vars(args) -> Result<Value> {
        let mut b = bind(&SIG_EXPAND_VARS, args)?;
        let scheme = b.take_or_none(0);
        let vars = b.take_or_none(1);
        expand_vars(_interp, &scheme, vars)
    }

    fn _init_non_posix(args) -> Result<Value> {
        let mut b = bind(&SIG_INIT_VARS, args)?;
        let vars = b.take_or_none(0);
        init_non_posix(_interp, &vars)?;
        Ok(Value::none())
    }

    fn _init_posix(args) -> Result<Value> {
        let mut b = bind(&SIG_INIT_POSIX, args)?;
        let vars = b.take_or_none(0);
        init_posix(_interp, &vars)?;
        Ok(Value::none())
    }

    fn _init_config_vars(args) -> Result<Value> {
        bind(&SIG_NOARGS_INIT, args)?;
        init_config_vars(_interp)?;
        Ok(Value::none())
    }

    fn _print_dict(args) -> Result<Value> {
        use crate::builtin_modules::cli_support::print;

        let mut b = bind(&SIG_PRINT_DICT, args)?;
        let title = b.take_or_none(0);
        let data = b.take_or_none(1);
        let items_fn = _interp.get_attr(&data, "items")?;
        let items = _interp.call_function_expanded(items_fn, &[])?;
        let sorted = call_builtin(_interp, "sorted", &[items])?;
        let pairs = _interp.collect_iterable(&sorted)?;
        let title_str = display(_interp, &title)?;
        for (index, pair) in pairs.into_iter().enumerate() {
            if index == 0 {
                print(_interp, &[Value::string(format!("{title_str}: "))])?;
            }
            let kv = _interp.collect_iterable(&pair)?;
            let key = kv.first().cloned().unwrap_or_else(Value::none);
            let value = kv.get(1).cloned().unwrap_or_else(Value::none);
            let k_str = display(_interp, &key)?;
            let v_str = display(_interp, &value)?;
            print(_interp, &[Value::string(format!("\t{k_str} = \"{v_str}\""))])?;
        }
        Ok(Value::none())
    }

    fn _main(args) -> Result<Value> {
        use crate::builtin_modules::cli_support::print;

        bind(&SIG_MAIN, args)?;
        let argv = sys_attr(_interp, "argv")?;
        if contains(_interp, &argv, Value::string("--generate-posix-vars"))? {
            if let Ok(gen_fn) = global(_interp, "_generate_posix_vars") {
                _interp.call_function_expanded(gen_fn, &[])?;
            }
            return Ok(Value::none());
        }
        let plat_val = call_global(_interp, "get_platform", &[])?;
        let platform = display(_interp, &plat_val)?;
        let ver_val = call_global(_interp, "get_python_version", &[])?;
        let py_ver = display(_interp, &ver_val)?;
        let scheme_val = call_global(_interp, "get_default_scheme", &[])?;
        let scheme = display(_interp, &scheme_val)?;
        print(_interp, &[Value::string(format!("Platform: \"{platform}\""))])?;
        print(
            _interp,
            &[Value::string(format!("Python version: \"{py_ver}\""))],
        )?;
        print(
            _interp,
            &[Value::string(format!(
                "Current installation scheme: \"{scheme}\""
            ))],
        )?;
        print(_interp, &[])?;
        let paths = call_global(_interp, "get_paths", &[])?;
        call_global(_interp, "_print_dict", &[Value::string("Paths"), paths])?;
        print(_interp, &[])?;
        let vars = call_global(_interp, "get_config_vars", &[])?;
        call_global(_interp, "_print_dict", &[Value::string("Variables"), vars])?;
        Ok(Value::none())
    }
}
