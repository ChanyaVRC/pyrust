//! CPython 3.12.3's docstrings for `runpy` (`Lib/runpy.py`), read back
//! by `__doc__`.  Generated from the live 3.12.3 objects.

pub(super) const MODULE_DOC: &str = r#"runpy.py - locating and running Python code using the module namespace

Provides support for locating and running Python scripts using the Python
module namespace instead of the native filesystem.

This allows Python code to play nicely with non-filesystem based PEP 302
importers when locating support scripts as well as when importing modules.
"#;

pub(super) const TEMP_MODULE_DOC: &str =
    r#"Temporarily replace a module in sys.modules with an empty namespace"#;

pub(super) const ERROR_DOC: &str =
    r#"Error that _run_module_as_main() should report without a traceback"#;

/// The docstring of a native `runpy` callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("runpy.")?;
    Some(match name {
        "_run_code" => Some(r#"Helper to run code in nominated namespace"#),
        "_run_module_code" => Some(r#"Helper to run code in new namespace with sys modified"#),
        "_get_module_details" => None,
        "_run_module_as_main" => Some(
            r#"Runs the designated module in the __main__ namespace

       Note that the executed module will have full access to the
       __main__ namespace. If this is not desirable, the run_module()
       function should be used to run the module code in a fresh namespace.

       At the very least, these variables in __main__ will be overwritten:
           __name__
           __file__
           __cached__
           __loader__
           __package__
    "#,
        ),
        "run_module" => Some(
            r#"Execute a module's code without importing it.

       mod_name -- an absolute module name or package name.

       Optional arguments:
       init_globals -- dictionary used to pre-populate the module’s
       globals dictionary before the code is executed.

       run_name -- if not None, this will be used for setting __name__;
       otherwise, __name__ will be set to mod_name + '__main__' if the
       named module is a package and to just mod_name otherwise.

       alter_sys -- if True, sys.argv[0] is updated with the value of
       __file__ and sys.modules[__name__] is updated with a temporary
       module object for the module being executed. Both are
       restored to their original values before the function returns.

       Returns the resulting module globals dictionary.
    "#,
        ),
        "_get_main_module_details" => None,
        "_get_code_from_file" => None,
        "run_path" => Some(
            r#"Execute code located at the specified filesystem location.

       path_name -- filesystem location of a Python script, zipfile,
       or directory containing a top level __main__.py script.

       Optional arguments:
       init_globals -- dictionary used to pre-populate the module’s
       globals dictionary before the code is executed.

       run_name -- if not None, this will be used to set __name__;
       otherwise, '<run_path>' will be used for __name__.

       Returns the resulting module globals dictionary.
    "#,
        ),
        _ => None,
    })
}
