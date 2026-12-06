//! Docstrings of `sysconfig`, verbatim from CPython 3.12.3 `Lib/sysconfig.py`.

pub(super) const MODULE_DOC: &str = r##"Access to Python's configuration information."##;

const INIT_NON_POSIX_DOC: &str = r##"Initialize the module as appropriate for NT"##;

const INIT_POSIX_DOC: &str = r##"Initialize the module as appropriate for POSIX systems."##;

const EXPAND_MAKEFILE_VARS_DOC: &str = r##"Expand Makefile-style variables -- "${foo}" or "$(foo)" -- in
    'string' according to 'vars' (a dictionary mapping variable names to
    values).  Variables not present in 'vars' are silently expanded to the
    empty string.  The variable values in 'vars' should not contain further
    variable expansions; if 'vars' is the output of 'parse_makefile()',
    you're fine.  Returns a variable-expanded version of 's'.
    "##;

const GET_CONFIG_H_FILENAME_DOC: &str = r##"Return the path of pyconfig.h."##;

const GET_CONFIG_VAR_DOC: &str = r##"Return the value of a single variable using the dictionary returned by
    'get_config_vars()'.

    Equivalent to get_config_vars().get(name)
    "##;

const GET_CONFIG_VARS_DOC: &str = r##"With no arguments, return a dictionary of all configuration
    variables relevant for the current platform.

    On Unix, this means every variable defined in Python's installed Makefile;
    On Windows it's a much smaller set.

    With arguments, return a list of values that result from looking up
    each argument in the configuration variable dictionary.
    "##;

const GET_MAKEFILE_FILENAME_DOC: &str = r##"Return the path of the Makefile."##;

const GET_PATH_DOC: &str = r##"Return a path corresponding to the scheme.

    ``scheme`` is the install scheme name.
    "##;

const GET_PATH_NAMES_DOC: &str = r##"Return a tuple containing the paths names."##;

const GET_PATHS_DOC: &str = r##"Return a mapping containing an install scheme.

    ``scheme`` is the install scheme name. If not provided, it will
    return the default scheme for the current platform.
    "##;

const GET_PLATFORM_DOC: &str = r##"Return a string that identifies the current platform.

    This is used mainly to distinguish platform-specific build directories and
    platform-specific built distributions.  Typically includes the OS name and
    version and the architecture (as supplied by 'os.uname()'), although the
    exact information included depends on the OS; on Linux, the kernel version
    isn't particularly important.

    Examples of returned values:
       linux-i586
       linux-alpha (?)
       solaris-2.6-sun4u

    Windows will return one of:
       win-amd64 (64bit Windows on AMD64 (aka x86_64, Intel64, EM64T, etc)
       win32 (all others - specifically, sys.platform is returned)

    For other non-POSIX platforms, currently just returns 'sys.platform'.

    "##;

const GET_SCHEME_NAMES_DOC: &str = r##"Return a tuple containing the schemes names."##;

const PARSE_CONFIG_H_DOC: &str = r##"Parse a config.h-style file.

    A dictionary containing name/value pairs is returned.  If an
    optional dictionary is passed in as the second argument, it is
    used instead of a new dictionary.
    "##;

const MAIN_DOC: &str = r##"Display all information sysconfig detains."##;

/// The docstring of a native `sysconfig` callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let doc = match registry_key {
        "sysconfig._init_non_posix" => INIT_NON_POSIX_DOC,
        "sysconfig._init_posix" => INIT_POSIX_DOC,
        "sysconfig.expand_makefile_vars" => EXPAND_MAKEFILE_VARS_DOC,
        "sysconfig.get_config_h_filename" => GET_CONFIG_H_FILENAME_DOC,
        "sysconfig.get_config_var" => GET_CONFIG_VAR_DOC,
        "sysconfig.get_config_vars" => GET_CONFIG_VARS_DOC,
        "sysconfig.get_makefile_filename" => GET_MAKEFILE_FILENAME_DOC,
        "sysconfig.get_path" => GET_PATH_DOC,
        "sysconfig.get_path_names" => GET_PATH_NAMES_DOC,
        "sysconfig.get_paths" => GET_PATHS_DOC,
        "sysconfig.get_platform" => GET_PLATFORM_DOC,
        "sysconfig.get_scheme_names" => GET_SCHEME_NAMES_DOC,
        "sysconfig.parse_config_h" => PARSE_CONFIG_H_DOC,
        "sysconfig._main" => MAIN_DOC,
        // Functions the Python source leaves without a docstring.
        "sysconfig._print_dict" => return Some(None),
        "sysconfig._expand_vars" => return Some(None),
        "sysconfig._extend_dict" => return Some(None),
        "sysconfig._get_preferred_schemes" => return Some(None),
        "sysconfig._getuserbase" => return Some(None),
        "sysconfig._init_config_vars" => return Some(None),
        "sysconfig._safe_realpath" => return Some(None),
        "sysconfig._subst_vars" => return Some(None),
        "sysconfig.get_default_scheme" => return Some(None),
        "sysconfig.get_preferred_scheme" => return Some(None),
        "sysconfig.get_python_version" => return Some(None),
        "sysconfig.is_python_build" => return Some(None),
        _ => return None,
    };
    Some(Some(doc))
}
