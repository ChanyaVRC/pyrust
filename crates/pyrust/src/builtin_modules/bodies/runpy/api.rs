//! The `def`s and class methods of `Lib/runpy.py`.
//!
//! As in the source, the module globals (`sys`, `importlib`, `io`, `os`,
//! `ModuleType`, `_TempModule`, `_ModifiedArgv0`, `_Error`, `_run_code`,
//! `_run_module_code`, `_get_module_details`, `_get_main_module_details`,
//! `_get_code_from_file`) are read at call time and every operation goes
//! through the Python protocols, so patched globals, importers, loaders and
//! `sys` attributes behave as in CPython.

use crate::builtin_modules::bz2::support::try_except;
use crate::builtin_modules::traceback::support::unpack;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    Sig, add, attr, bind, builtin, call, call_global, call_kw, delitem, equals, getattr_opt,
    getitem, global, is_same, isinstance, method, new_exception, raise_from, raise_new, repr_of, s,
    set_attr, setitem, sig, sig_star, str_of, str_text, sys_attr, truthy, try_catch, warn_runtime,
    with_cm_as, with_context,
};

// ---------------------------------------------------------------------------
// _TempModule
// ---------------------------------------------------------------------------

const TEMP_MODULE_INIT: Sig = sig("_TempModule.__init__", &["self", "mod_name"], 0);
const TEMP_MODULE_ENTER: Sig = sig("_TempModule.__enter__", &["self"], 0);
const TEMP_MODULE_EXIT: Sig = sig_star("_TempModule.__exit__", &["self"], 0);

pub(super) fn temp_module_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&TEMP_MODULE_INIT, args)?;
    let this = b.req(0);
    let mod_name = b.req(1);
    set_attr(interp, &this, "mod_name", mod_name.clone())?;
    let module_type = global("ModuleType")?;
    let module = call(interp, module_type, &[mod_name])?;
    set_attr(interp, &this, "module", module)?;
    set_attr(interp, &this, "_saved_module", Value::list(Vec::new()))?;
    Ok(Value::none())
}

pub(super) fn temp_module_enter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&TEMP_MODULE_ENTER, args)?.req(0);
    let mod_name = attr(interp, &this, "mod_name")?;
    let modules = sys_attr(interp, "modules")?;
    // try:
    //     self._saved_module.append(sys.modules[mod_name])
    // except KeyError:
    //     pass
    let saved = attr(interp, &this, "_saved_module")?;
    let _ = try_except(interp, "KeyError", |interp| {
        let existing = getitem(interp, &modules, &mod_name)?;
        method(interp, &saved, "append", &[existing])
    })?;
    let modules = sys_attr(interp, "modules")?;
    let module = attr(interp, &this, "module")?;
    setitem(interp, &modules, &mod_name, module)?;
    Ok(this)
}

pub(super) fn temp_module_exit(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&TEMP_MODULE_EXIT, args)?.req(0);
    let saved = attr(interp, &this, "_saved_module")?;
    let mod_name = attr(interp, &this, "mod_name")?;
    let modules = sys_attr(interp, "modules")?;
    if truthy(interp, &saved)? {
        let original = getitem(interp, &saved, &Value::int(0))?;
        setitem(interp, &modules, &mod_name, original)?;
    } else {
        delitem(interp, &modules, &mod_name)?;
    }
    set_attr(interp, &this, "_saved_module", Value::list(Vec::new()))?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _ModifiedArgv0
// ---------------------------------------------------------------------------

const MODIFIED_ARGV0_INIT: Sig = sig("_ModifiedArgv0.__init__", &["self", "value"], 0);
const MODIFIED_ARGV0_ENTER: Sig = sig("_ModifiedArgv0.__enter__", &["self"], 0);
const MODIFIED_ARGV0_EXIT: Sig = sig_star("_ModifiedArgv0.__exit__", &["self"], 0);

pub(super) fn modified_argv0_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&MODIFIED_ARGV0_INIT, args)?;
    let this = b.req(0);
    let value = b.req(1);
    set_attr(interp, &this, "value", value)?;
    // self._saved_value = self._sentinel = object()
    let object = builtin(interp, "object")?;
    let sentinel = call(interp, object, &[])?;
    set_attr(interp, &this, "_saved_value", sentinel.clone())?;
    set_attr(interp, &this, "_sentinel", sentinel)?;
    Ok(Value::none())
}

pub(super) fn modified_argv0_enter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&MODIFIED_ARGV0_ENTER, args)?.req(0);
    let saved = attr(interp, &this, "_saved_value")?;
    let sentinel = attr(interp, &this, "_sentinel")?;
    if !is_same(interp, &saved, &sentinel)? {
        return Err(new_exception(
            interp,
            "RuntimeError",
            &[s("Already preserving saved value")],
        ));
    }
    let argv = sys_attr(interp, "argv")?;
    let first = getitem(interp, &argv, &Value::int(0))?;
    set_attr(interp, &this, "_saved_value", first)?;
    let argv = sys_attr(interp, "argv")?;
    let value = attr(interp, &this, "value")?;
    setitem(interp, &argv, &Value::int(0), value)?;
    Ok(Value::none())
}

pub(super) fn modified_argv0_exit(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&MODIFIED_ARGV0_EXIT, args)?.req(0);
    let sentinel = attr(interp, &this, "_sentinel")?;
    set_attr(interp, &this, "value", sentinel)?;
    let argv = sys_attr(interp, "argv")?;
    let saved = attr(interp, &this, "_saved_value")?;
    setitem(interp, &argv, &Value::int(0), saved)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _run_code / _run_module_code
// ---------------------------------------------------------------------------

const RUN_CODE: Sig = sig(
    "_run_code",
    &[
        "code",
        "run_globals",
        "init_globals",
        "mod_name",
        "mod_spec",
        "pkg_name",
        "script_name",
    ],
    5,
);
const RUN_MODULE_CODE: Sig = sig(
    "_run_module_code",
    &[
        "code",
        "init_globals",
        "mod_name",
        "mod_spec",
        "pkg_name",
        "script_name",
    ],
    5,
);

/// The arguments of `_run_code` / `_run_module_code` after the code (and
/// namespace) arguments, `None` where the default applies.
struct RunArgs {
    init_globals: Value,
    mod_name: Value,
    mod_spec: Value,
    pkg_name: Value,
    script_name: Value,
}

pub(super) fn run_code(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&RUN_CODE, args)?;
    let code = b.req(0);
    let run_globals = b.req(1);
    let run = RunArgs {
        init_globals: b.or_none(2),
        mod_name: b.or_none(3),
        mod_spec: b.or_none(4),
        pkg_name: b.or_none(5),
        script_name: b.or_none(6),
    };
    run_code_impl(interp, code, run_globals, run)
}

/// `_run_code(code, run_globals, ...)`: run `code` in the nominated
/// namespace.
fn run_code_impl(
    interp: &mut Interpreter,
    code: Value,
    run_globals: Value,
    run: RunArgs,
) -> Result<Value> {
    let RunArgs {
        init_globals,
        mod_name,
        mod_spec,
        mut pkg_name,
        script_name,
    } = run;
    if !init_globals.is_none() {
        method(interp, &run_globals, "update", &[init_globals])?;
    }
    let (loader, fname, cached);
    if mod_spec.is_none() {
        loader = Value::none();
        fname = script_name;
        cached = Value::none();
    } else {
        loader = attr(interp, &mod_spec, "loader")?;
        fname = attr(interp, &mod_spec, "origin")?;
        cached = attr(interp, &mod_spec, "cached")?;
        if pkg_name.is_none() {
            pkg_name = attr(interp, &mod_spec, "parent")?;
        }
    }
    let update = attr(interp, &run_globals, "update")?;
    call_kw(
        interp,
        update,
        &[],
        &[
            ("__name__", mod_name),
            ("__file__", fname),
            ("__cached__", cached),
            ("__doc__", Value::none()),
            ("__loader__", loader),
            ("__package__", pkg_name),
            ("__spec__", mod_spec),
        ],
    )?;
    let exec = builtin(interp, "exec")?;
    call(interp, exec, &[code, run_globals.clone()])?;
    Ok(run_globals)
}

pub(super) fn run_module_code(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&RUN_MODULE_CODE, args)?;
    let code = b.req(0);
    let run = RunArgs {
        init_globals: b.or_none(1),
        mod_name: b.or_none(2),
        mod_spec: b.or_none(3),
        pkg_name: b.or_none(4),
        script_name: b.or_none(5),
    };
    run_module_code_impl(interp, code, run)
}

/// `_run_module_code(code, ...)`: run `code` in a new namespace with `sys`
/// modified.
fn run_module_code_impl(interp: &mut Interpreter, code: Value, run: RunArgs) -> Result<Value> {
    let fname = if run.mod_spec.is_none() {
        run.script_name.clone()
    } else {
        attr(interp, &run.mod_spec, "origin")?
    };
    let temp_module_class = global("_TempModule")?;
    let temp_module = call(
        interp,
        temp_module_class,
        std::slice::from_ref(&run.mod_name),
    )?;
    let outer = with_cm_as(interp, &temp_module, |interp, temp_module| {
        let argv0_class = global("_ModifiedArgv0")?;
        let argv0 = call(interp, argv0_class, &[fname])?;
        with_cm_as(interp, &argv0, |interp, _entered| {
            let module = attr(interp, &temp_module, "module")?;
            let mod_globals = attr(interp, &module, "__dict__")?;
            let RunArgs {
                init_globals,
                mod_name,
                mod_spec,
                pkg_name,
                script_name,
            } = run;
            let args = [
                code.clone(),
                mod_globals.clone(),
                init_globals.clone(),
                mod_name.clone(),
                mod_spec.clone(),
                pkg_name.clone(),
                script_name.clone(),
            ];
            call_global(interp, "_run_code", &args, |interp| {
                run_code_impl(
                    interp,
                    code,
                    mod_globals.clone(),
                    RunArgs {
                        init_globals,
                        mod_name,
                        mod_spec,
                        pkg_name,
                        script_name,
                    },
                )
            })?;
            Ok(mod_globals)
        })
    })?;
    // Copy the globals of the temporary module, as they may be cleared when
    // the temporary module goes away.
    let mod_globals = outer.flatten().ok_or_else(|| {
        PyError::named(
            "UnboundLocalError",
            "cannot access local variable 'mod_globals' where it is not associated with a value",
        )
    })?;
    method(interp, &mod_globals, "copy", &[])
}

// ---------------------------------------------------------------------------
// _get_module_details
// ---------------------------------------------------------------------------

const GET_MODULE_DETAILS: Sig = sig("_get_module_details", &["mod_name", "error"], 1);

pub(super) fn get_module_details(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&GET_MODULE_DETAILS, args)?;
    let mod_name = b.req(0);
    let error = match b.or_none(1) {
        error if !error.is_none() => error,
        _ => builtin(interp, "ImportError")?,
    };
    get_module_details_impl(interp, mod_name, error)
}

/// The default of the `error` parameter of `_get_module_details` and
/// `_get_main_module_details`.
fn import_error(interp: &mut Interpreter) -> Result<Value> {
    builtin(interp, "ImportError")
}

/// `mod_name.startswith(".")`.
fn starts_with_dot(interp: &mut Interpreter, text: &Value) -> Result<bool> {
    if let Some(text) = text.as_str() {
        return Ok(text.starts_with('.'));
    }
    let result = method(interp, text, "startswith", &[s(".")])?;
    truthy(interp, &result)
}

/// `mod_name.endswith(suffix)`.
fn ends_with(interp: &mut Interpreter, text: &Value, suffix: &str) -> Result<bool> {
    let result = method(interp, text, "endswith", &[s(suffix)])?;
    truthy(interp, &result)
}

/// `error` was raised: `except error:`.
fn matches_error(interp: &mut Interpreter, exc: &Value, error: &Value) -> Result<bool> {
    isinstance(interp, exc, error)
}

fn get_module_details_impl(
    interp: &mut Interpreter,
    mod_name: Value,
    error: Value,
) -> Result<Value> {
    if starts_with_dot(interp, &mod_name)? {
        return Err(raise_new(
            interp,
            &error,
            "Relative module names not supported".to_string(),
        ));
    }
    // pkg_name, _, _ = mod_name.rpartition(".")
    let parts = method(interp, &mod_name, "rpartition", &[s(".")])?;
    let pkg_name = unpack(interp, &parts, 3)?.swap_remove(0);
    if truthy(interp, &pkg_name)? {
        import_parent(interp, &mod_name, &pkg_name)?;
    }

    let importlib = global("importlib")?;
    let util = attr(interp, &importlib, "util")?;
    let found = try_catch(interp, |interp| {
        method(interp, &util, "find_spec", std::slice::from_ref(&mod_name))
    })?;
    let spec = match found {
        Ok(spec) => spec,
        Err(caught) => {
            if !["ImportError", "AttributeError", "TypeError", "ValueError"]
                .iter()
                .any(|name| caught.is(name))
            {
                return Err(caught.reraise());
            }
            return caught.handle(interp, |interp, ex| {
                let mut msg = format!(
                    "Error while finding module specification for {} ({}: {})",
                    repr_of(interp, &mod_name)?,
                    super::support::type_name(ex),
                    str_of(interp, ex)?
                );
                if ends_with(interp, &mod_name, ".py")? {
                    let text = str_text(&mod_name).unwrap_or_default();
                    let stem = text.strip_suffix(".py").unwrap_or(&text);
                    msg.push_str(&format!(
                        ". Try using '{stem}' instead of '{text}' as the module name."
                    ));
                }
                let raised = raise_new(interp, &error, msg);
                Err(raise_from(interp, raised, ex))
            });
        }
    };
    if spec.is_none() {
        let name = str_of(interp, &mod_name)?;
        return Err(raise_new(interp, &error, format!("No module named {name}")));
    }
    let search_locations = attr(interp, &spec, "submodule_search_locations")?;
    if !search_locations.is_none() {
        if equals(interp, &mod_name, &s("__main__"))? || ends_with(interp, &mod_name, ".__main__")?
        {
            return Err(raise_new(
                interp,
                &error,
                "Cannot use package as __main__ module".to_string(),
            ));
        }
        let pkg_main_name = add(interp, &mod_name, &s(".__main__"))?;
        let attempt = try_catch(interp, |interp| {
            call_global(
                interp,
                "_get_module_details",
                &[pkg_main_name.clone(), error.clone()],
                |interp| get_module_details_impl(interp, pkg_main_name.clone(), error.clone()),
            )
        })?;
        return match attempt {
            Ok(details) => Ok(details),
            Err(caught) => {
                if !matches_error(interp, &caught.exc, &error)? {
                    return Err(caught.reraise());
                }
                let modules = sys_attr(interp, "modules")?;
                let loaded = interp.eval_in(modules, mod_name.clone())?;
                if !truthy(interp, &loaded)? {
                    // No module loaded; being a package is irrelevant.
                    return Err(caught.reraise());
                }
                caught.handle(interp, |interp, e| {
                    let message = format!(
                        "{}; {} is a package and cannot be directly executed",
                        str_of(interp, e)?,
                        repr_of(interp, &mod_name)?
                    );
                    let raised = raise_new(interp, &error, message);
                    Err(with_context(interp, raised, e))
                })
            }
        };
    }
    let loader = attr(interp, &spec, "loader")?;
    if loader.is_none() {
        let name = repr_of(interp, &mod_name)?;
        return Err(raise_new(
            interp,
            &error,
            format!("{name} is a namespace package and cannot be executed"),
        ));
    }
    if super::native_modules::is_builtin_importer(interp, &loader)?
        && let Some(name_str) = mod_name.as_str().map(str::to_string)
        && (crate::builtin_modules::is_builtin_module(&name_str)
            || super::native_modules::is_native_package_main_submodule(&name_str))
    {
        if super::native_modules::is_c_builtin_without_code(interp, &name_str)? {
            return Err(raise_new(
                interp,
                &error,
                format!("No code object available for {name_str}"),
            ));
        }
        let origin = super::native_modules::native_module_origin(&name_str);
        let run_spec = if attr(interp, &spec, "origin")
            .ok()
            .and_then(|v| v.as_str().map(|s| s == "built-in"))
            .unwrap_or(false)
        {
            super::native_modules::build_native_run_spec(interp, &mod_name, &loader, &origin)?
        } else {
            spec
        };
        let code = super::native_modules::make_native_module_code(&name_str, &origin);
        return Ok(Value::tuple(vec![mod_name, run_spec, code]));
    }
    let loaded = try_catch(interp, |interp| {
        method(interp, &loader, "get_code", std::slice::from_ref(&mod_name))
    })?;
    let code = match loaded {
        Ok(code) => code,
        Err(caught) => {
            if !caught.is("ImportError") {
                return Err(caught.reraise());
            }
            return caught.handle(interp, |interp, e| {
                let message = str_of(interp, e)?;
                let raised = raise_new(interp, &error, message);
                Err(raise_from(interp, raised, e))
            });
        }
    };
    if code.is_none() {
        let name = str_of(interp, &mod_name)?;
        return Err(raise_new(
            interp,
            &error,
            format!("No code object available for {name}"),
        ));
    }
    Ok(Value::tuple(vec![mod_name, spec, code]))
}

/// The parent-package part of `_get_module_details`: import the parent,
/// tolerate a missing ancestor, and warn when the module is already in
/// `sys.modules`.
fn import_parent(interp: &mut Interpreter, mod_name: &Value, pkg_name: &Value) -> Result<()> {
    // Try importing the parent to avoid catching initialization errors
    let import = builtin(interp, "__import__")?;
    let imported = try_catch(interp, |interp| {
        call(interp, import, std::slice::from_ref(pkg_name))
    })?;
    if let Err(caught) = imported {
        if !caught.is("ImportError") {
            return Err(caught.reraise());
        }
        // If the parent or higher ancestor package is missing, let the
        // error be raised by find_spec() below and then be caught. But do
        // not allow other errors to be caught.
        let e_name = getattr_opt(interp, &caught.exc, "name")?.unwrap_or_else(Value::none);
        let reraise = if e_name.is_none() {
            true
        } else if equals(interp, &e_name, pkg_name)? {
            false
        } else {
            let prefix = add(interp, &e_name, &s("."))?;
            let covered = method(interp, pkg_name, "startswith", &[prefix])?;
            !truthy(interp, &covered)?
        };
        if reraise {
            return Err(caught.reraise());
        }
        caught.leave();
    }
    // Warn if the module has already been imported under its normal name
    let modules = sys_attr(interp, "modules")?;
    let existing = method(interp, &modules, "get", std::slice::from_ref(mod_name))?;
    if !existing.is_none() && getattr_opt(interp, &existing, "__path__")?.is_none() {
        let message = format!(
            "{mod} found in sys.modules after import of package {pkg}, but prior to \
             execution of {mod}; this may result in unpredictable behaviour",
            mod = repr_of(interp, mod_name)?,
            pkg = repr_of(interp, pkg_name)?
        );
        warn_runtime(interp, message)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// _run_module_as_main / run_module
// ---------------------------------------------------------------------------

const RUN_MODULE_AS_MAIN: Sig = sig("_run_module_as_main", &["mod_name", "alter_argv"], 1);
const RUN_MODULE: Sig = sig(
    "run_module",
    &["mod_name", "init_globals", "run_name", "alter_sys"],
    3,
);

pub(super) fn run_module_as_main(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&RUN_MODULE_AS_MAIN, args)?;
    let mod_name = b.req(0);
    let alter_argv = b.or(1, || Value::bool_(true));
    let error_class = global("_Error")?;
    let outcome = try_catch(interp, |interp| {
        if truthy(interp, &alter_argv)? || !equals(interp, &mod_name, &s("__main__"))? {
            // i.e. -m switch
            call_global(
                interp,
                "_get_module_details",
                &[mod_name.clone(), error_class.clone()],
                |interp| get_module_details_impl(interp, mod_name.clone(), error_class.clone()),
            )
        } else {
            // i.e. directory or zipfile execution
            call_global(
                interp,
                "_get_main_module_details",
                std::slice::from_ref(&error_class),
                |interp| get_main_module_details_impl(interp, error_class.clone()),
            )
        }
    })?;
    let details = match outcome {
        Ok(details) => details,
        Err(caught) => {
            if !matches_error(interp, &caught.exc, &error_class)? {
                return Err(caught.reraise());
            }
            return caught.handle(interp, |interp, exc| {
                let executable = sys_attr(interp, "executable")?;
                let message = format!("{}: {}", str_of(interp, &executable)?, str_of(interp, exc)?);
                let sys = global("sys")?;
                method(interp, &sys, "exit", &[Value::string(message)])?;
                Err(PyError::named(
                    "UnboundLocalError",
                    "cannot access local variable 'mod_spec' where it is not associated \
                     with a value",
                ))
            });
        }
    };
    let mut parts = unpack(interp, &details, 3)?;
    let code = parts.swap_remove(2);
    let mod_spec = parts.swap_remove(1);
    let modules = sys_attr(interp, "modules")?;
    let main_module = getitem(interp, &modules, &s("__main__"))?;
    let main_globals = attr(interp, &main_module, "__dict__")?;
    if truthy(interp, &alter_argv)? {
        let argv = sys_attr(interp, "argv")?;
        let origin = attr(interp, &mod_spec, "origin")?;
        setitem(interp, &argv, &Value::int(0), origin)?;
    }
    let args = [
        code.clone(),
        main_globals.clone(),
        Value::none(),
        s("__main__"),
        mod_spec.clone(),
    ];
    call_global(interp, "_run_code", &args, |interp| {
        run_code_impl(
            interp,
            code,
            main_globals,
            RunArgs {
                init_globals: Value::none(),
                mod_name: s("__main__"),
                mod_spec,
                pkg_name: Value::none(),
                script_name: Value::none(),
            },
        )
    })
}

pub(super) fn run_module(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&RUN_MODULE, args)?;
    let mod_name = b.req(0);
    let init_globals = b.or_none(1);
    let run_name = b.or_none(2);
    let alter_sys = b.or(3, || Value::bool_(false));
    let details = call_global(
        interp,
        "_get_module_details",
        std::slice::from_ref(&mod_name),
        |interp| {
            let error = import_error(interp)?;
            get_module_details_impl(interp, mod_name.clone(), error)
        },
    )?;
    let mut parts = unpack(interp, &details, 3)?;
    let code = parts.swap_remove(2);
    let mod_spec = parts.swap_remove(1);
    let mod_name = parts.swap_remove(0);
    let run_name = if run_name.is_none() {
        mod_name
    } else {
        run_name
    };
    if truthy(interp, &alter_sys)? {
        let args = [
            code.clone(),
            init_globals.clone(),
            run_name.clone(),
            mod_spec.clone(),
        ];
        return call_global(interp, "_run_module_code", &args, |interp| {
            run_module_code_impl(
                interp,
                code,
                RunArgs {
                    init_globals,
                    mod_name: run_name,
                    mod_spec,
                    pkg_name: Value::none(),
                    script_name: Value::none(),
                },
            )
        });
    }
    // Leave the sys module alone
    let run_globals = Value::dict(crate::value::PyDict::default());
    let args = [
        code.clone(),
        run_globals.clone(),
        init_globals.clone(),
        run_name.clone(),
        mod_spec.clone(),
    ];
    call_global(interp, "_run_code", &args, |interp| {
        run_code_impl(
            interp,
            code,
            run_globals,
            RunArgs {
                init_globals,
                mod_name: run_name,
                mod_spec,
                pkg_name: Value::none(),
                script_name: Value::none(),
            },
        )
    })
}

// ---------------------------------------------------------------------------
// _get_main_module_details
// ---------------------------------------------------------------------------

const GET_MAIN_MODULE_DETAILS: Sig = sig("_get_main_module_details", &["error"], 1);

pub(super) fn get_main_module_details(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&GET_MAIN_MODULE_DETAILS, args)?;
    let error = match b.or_none(0) {
        error if !error.is_none() => error,
        _ => import_error(interp)?,
    };
    get_main_module_details_impl(interp, error)
}

/// Locate the `__main__` module for directory or zipfile execution, moving
/// the standard `__main__` out of the way so that its pre-existing
/// `__loader__` entry does not cause issues.
fn get_main_module_details_impl(interp: &mut Interpreter, error: Value) -> Result<Value> {
    let main_name = s("__main__");
    let modules = sys_attr(interp, "modules")?;
    let saved_main = getitem(interp, &modules, &main_name)?;
    delitem(interp, &modules, &main_name)?;
    let outcome = main_module_details(interp, &main_name, &error);
    // finally:
    let modules = sys_attr(interp, "modules")?;
    setitem(interp, &modules, &main_name, saved_main)?;
    outcome
}

/// The `try` / `except ImportError` of `_get_main_module_details`.
fn main_module_details(
    interp: &mut Interpreter,
    main_name: &Value,
    error: &Value,
) -> Result<Value> {
    let attempt = try_catch(interp, |interp| {
        call_global(
            interp,
            "_get_module_details",
            std::slice::from_ref(main_name),
            |interp| {
                let default_error = import_error(interp)?;
                get_module_details_impl(interp, main_name.clone(), default_error)
            },
        )
    })?;
    match attempt {
        Ok(details) => Ok(details),
        Err(caught) => {
            if !caught.is("ImportError") {
                return Err(caught.reraise());
            }
            let text = str_of(interp, &caught.exc)?;
            if !text.contains("__main__") {
                return Err(caught.reraise());
            }
            caught.handle(interp, |interp, exc| {
                let path = sys_attr(interp, "path")?;
                let first = getitem(interp, &path, &Value::int(0))?;
                let message = format!(
                    "can't find {} module in {}",
                    repr_of(interp, main_name)?,
                    repr_of(interp, &first)?
                );
                let raised = raise_new(interp, error, message);
                Err(raise_from(interp, raised, exc))
            })
        }
    }
}

// ---------------------------------------------------------------------------
// _get_code_from_file / run_path
// ---------------------------------------------------------------------------

const GET_CODE_FROM_FILE: Sig = sig("_get_code_from_file", &["run_name", "fname"], 0);
const RUN_PATH: Sig = sig("run_path", &["path_name", "init_globals", "run_name"], 2);

pub(super) fn get_code_from_file(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&GET_CODE_FROM_FILE, args)?;
    let _run_name = b.req(0);
    let fname = b.req(1);
    get_code_from_file_impl(interp, fname)
}

/// `_get_code_from_file(run_name, fname)`: `(code, fname)`.
fn get_code_from_file_impl(interp: &mut Interpreter, fname: Value) -> Result<Value> {
    // Check for a compiled file first
    // from pkgutil import read_code
    let pkgutil = interp.load_module("pkgutil")?;
    let read_code = attr(interp, &pkgutil, "read_code")?;
    let os = global("os")?;
    let decoded = method(interp, &os, "fsdecode", std::slice::from_ref(&fname))?;
    let os_path = attr(interp, &os, "path")?;
    let decoded_path = method(interp, &os_path, "abspath", &[decoded])?;
    let io = global("io")?;
    let open_code = attr(interp, &io, "open_code")?;
    let file = call(
        interp,
        open_code.clone(),
        std::slice::from_ref(&decoded_path),
    )?;
    let mut code = with_cm_as(interp, &file, |interp, f| call(interp, read_code, &[f]))?
        .unwrap_or_else(Value::none);
    if code.is_none() {
        // That didn't work, so try it as normal source code
        let file = call(interp, open_code, &[decoded_path])?;
        let compile = builtin(interp, "compile")?;
        code = with_cm_as(interp, &file, |interp, f| {
            let source = method(interp, &f, "read", &[])?;
            call(interp, compile, &[source, fname.clone(), s("exec")])
        })?
        .unwrap_or_else(Value::none);
    }
    Ok(Value::tuple(vec![code, fname]))
}

pub(super) fn run_path(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&RUN_PATH, args)?;
    let path_name = b.req(0);
    let init_globals = b.or_none(1);
    let run_name = match b.or_none(2) {
        name if !name.is_none() => name,
        _ => s("<run_path>"),
    };
    // pkg_name = run_name.rpartition(".")[0]
    let parts = method(interp, &run_name, "rpartition", &[s(".")])?;
    let pkg_name = getitem(interp, &parts, &Value::int(0))?;
    // from pkgutil import get_importer
    let pkgutil = interp.load_module("pkgutil")?;
    let get_importer = attr(interp, &pkgutil, "get_importer")?;
    let importer = call(interp, get_importer, std::slice::from_ref(&path_name))?;
    if importer.is_none() {
        // Not a valid sys.path entry, so run the code directly
        // execfile() doesn't help as we want to allow compiled files
        let loaded = call_global(
            interp,
            "_get_code_from_file",
            &[run_name.clone(), path_name.clone()],
            |interp| get_code_from_file_impl(interp, path_name.clone()),
        )?;
        let mut parts = unpack(interp, &loaded, 2)?;
        let fname = parts.swap_remove(1);
        let code = parts.swap_remove(0);
        return call_module_code(interp, code, init_globals, run_name, pkg_name, fname);
    }
    // Finder is defined for path, so add it to the start of sys.path
    let sys_path = sys_attr(interp, "path")?;
    method(
        interp,
        &sys_path,
        "insert",
        &[Value::int(0), path_name.clone()],
    )?;
    let outcome = run_path_directory(interp, &path_name, init_globals, run_name, pkg_name);
    // finally:
    //     try:
    //         sys.path.remove(path_name)
    //     except ValueError:
    //         pass
    let sys_path = sys_attr(interp, "path")?;
    let _ = try_except(interp, "ValueError", |interp| {
        method(
            interp,
            &sys_path,
            "remove",
            std::slice::from_ref(&path_name),
        )
    })?;
    outcome
}

/// `_run_module_code(code, init_globals, run_name, pkg_name=pkg_name,
/// script_name=fname)`.
fn call_module_code(
    interp: &mut Interpreter,
    code: Value,
    init_globals: Value,
    run_name: Value,
    pkg_name: Value,
    fname: Value,
) -> Result<Value> {
    let callee = global("_run_module_code")?;
    if let crate::value::ValueKind::BuiltinFunction(key) = callee.kind()
        && key.strip_prefix("runpy.") == Some("_run_module_code")
    {
        return run_module_code_impl(
            interp,
            code,
            RunArgs {
                init_globals,
                mod_name: run_name,
                mod_spec: Value::none(),
                pkg_name,
                script_name: fname,
            },
        );
    }
    call_kw(
        interp,
        callee,
        &[code, init_globals, run_name],
        &[("pkg_name", pkg_name), ("script_name", fname)],
    )
}

/// The `try` body of `run_path` for a directory or zip archive.
fn run_path_directory(
    interp: &mut Interpreter,
    path_name: &Value,
    init_globals: Value,
    run_name: Value,
    pkg_name: Value,
) -> Result<Value> {
    // Here's where things are a little different from the run_module case.
    // There, we only had to replace the module in sys while the code was
    // running and doing so was somewhat optional. Here, we have no choice
    // and we have to remove it even while we read the code. If we don't do
    // this, a __loader__ attribute in the existing __main__ module may
    // prevent location of the new module.
    let details = call_global(interp, "_get_main_module_details", &[], |interp| {
        let error = import_error(interp)?;
        get_main_module_details_impl(interp, error)
    })?;
    let mut parts = unpack(interp, &details, 3)?;
    let code = parts.swap_remove(2);
    let mod_spec = parts.swap_remove(1);
    let temp_module_class = global("_TempModule")?;
    let temp_module = call(interp, temp_module_class, std::slice::from_ref(&run_name))?;
    let outcome = with_cm_as(interp, &temp_module, |interp, temp_module| {
        let argv0_class = global("_ModifiedArgv0")?;
        let argv0 = call(interp, argv0_class, std::slice::from_ref(path_name))?;
        with_cm_as(interp, &argv0, |interp, _entered| {
            let module = attr(interp, &temp_module, "module")?;
            let mod_globals = attr(interp, &module, "__dict__")?;
            let args = [
                code.clone(),
                mod_globals.clone(),
                init_globals.clone(),
                run_name.clone(),
                mod_spec.clone(),
                pkg_name.clone(),
            ];
            let globals = call_global(interp, "_run_code", &args, |interp| {
                run_code_impl(
                    interp,
                    code,
                    mod_globals,
                    RunArgs {
                        init_globals,
                        mod_name: run_name,
                        mod_spec,
                        pkg_name,
                        script_name: Value::none(),
                    },
                )
            })?;
            method(interp, &globals, "copy", &[])
        })
    })?;
    outcome.flatten().ok_or_else(|| {
        PyError::runtime("runpy: a context manager suppressed the exception of run_path".into())
    })
}
