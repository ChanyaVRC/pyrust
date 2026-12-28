//! Per-module registration for built-in callables.
//!
//! **Single source of truth.**  Every built-in module — its Python-level
//! name, its Rust module ident, the file holding its functions — is
//! declared exactly once in the `pyrust_builtin_modules!` invocation
//! below.  Adding a new module is a one-line edit; nothing else in the
//! crate needs to change.
//!
//! The macro expands each entry into an inline `pub mod <ident> { … }`
//! that:
//! - sets a sibling `MODULE_NAME: &'static str` constant carrying the
//!   Python-level name (so the body file never has to repeat it),
//! - `include!`s the body file under `bodies/<ident>.rs`,
//! - contributes one row to the registry's module table (`MODULE_REGS`), so
//!   its callables are registered lazily, the first time one is looked up,
//! - is wired into the `import` path (via `load_builtin_module`).

#[macro_use]
pub(crate) mod macros;
pub(crate) mod asyncio_rt;
pub(crate) mod asyncio_submodules;
pub(crate) mod capi_rt;
pub(crate) mod cli_support;
#[cfg(any(unix, test))]
pub(crate) mod crypt_engine;
#[cfg(any(unix, test))]
pub(crate) mod crypt_tables;
pub(crate) mod ctypes_rt;
#[cfg(any(unix, test))]
pub(crate) mod curses_engine;
pub(crate) mod encodings_codecs;
pub(crate) mod internal_shims;
pub(crate) mod mp_rt;
pub(crate) mod native_packages;
pub(crate) mod ssl_engine;

use crate::builtin_registry::{BuiltinReg, ModuleRegs};
use crate::value::Value;

/// Declares the set of built-in modules.
///
/// Syntax:
/// - `ident` — module whose Python-level name equals the Rust ident
///   (e.g. `math`, `sys`).  Body file: `bodies/<ident>.rs`.  Functions
///   register as `"<ident>.<short>"`.
/// - `"py.dotted.name" as ident` — module with a dotted Python-level name
///   that the Rust ident can't represent (e.g. `"os.path" as os_path`).
/// - `@flat ident` — **flat-namespace** module.  Functions register
///   under their short name only (no `<ident>.` prefix), so this is the
///   form for Python's built-in `builtins` module whose members
///   (`abs`, `len`, `print`, …) are accessed without a prefix.  The
///   module is *also* importable (`import builtins`) with its Python
///   name set to the Rust ident.
///
/// For each entry the macro emits, in this file's scope:
/// - `pub mod <ident> { … }` with the module's identity injected by
///   [`pyrust_module_identity!`] — `MODULE_NAME` (Python-level name for
///   `PyModule.name` + `import`), `FN_PREFIX`, and `__pyrust_qualname!`
///   (which prepends the prefix to a function's short name at compile time
///   to form its registration name) — followed by
///   `include!("bodies/<ident>.rs")`.
/// - one branch of [`load_builtin_module`] keyed on the Python-level name,
/// - one row of [`MODULE_REGS`] pointing at the module's `REGS` slice.
///
/// Body files therefore never need to know their own module name — the
/// macro injects the identity and the body's `pyrust_module!` reads it via
/// the surrounding scope.
/// Helper emitting one `pub mod <ident>` item per entry in
/// [`pyrust_builtin_modules!`]. Expanding each entry independently keeps
/// macro recursion depth O(1) regardless of how many built-in modules exist.
macro_rules! pyrust_builtin_mod_def {
    ($(#[cfg($($cfg:tt)*)])* @flat $ident:ident) => {
        $(#[cfg($($cfg)*)])*
        pub mod $ident {
            pyrust_module_identity!(@flat stringify!($ident));

            include!(concat!("bodies/", stringify!($ident), ".rs"));
        }
    };
    ($(#[cfg($($cfg:tt)*)])* $py_name:literal as $ident:ident) => {
        $(#[cfg($($cfg)*)])*
        pub mod $ident {
            pyrust_module_identity!($py_name);

            include!(concat!("bodies/", stringify!($ident), ".rs"));
        }
    };
    ($(#[cfg($($cfg:tt)*)])* $ident:ident) => {
        $(#[cfg($($cfg)*)])*
        pub mod $ident {
            pyrust_module_identity!(stringify!($ident));

            include!(concat!("bodies/", stringify!($ident), ".rs"));
        }
    };
}

/// Helper expanding one entry's Python-level module name expression.
macro_rules! pyrust_builtin_mod_name {
    ($py_name:literal as $ident:ident) => {
        $py_name
    };
    ($ident:ident) => {
        stringify!($ident)
    };
}

/// Helper expanding one entry's lazily registered `REGS` slice.
///
/// A `@flat` module registers under bare names, which no module prefix can
/// resolve; its callables belong to the registry's always-available tier
/// instead (see [`TIER1_REG_FAMILIES`]), so its row here is empty.
macro_rules! pyrust_builtin_mod_regs {
    (@flat $ident:ident) => {
        &[]
    };
    ($ident:ident) => {
        $ident::REGS
    };
}

macro_rules! pyrust_builtin_modules {
    (
        $(
            $(#[cfg($($cfg:tt)*)])*
            $(@ $flat:ident)? $($py_name:literal as)? $ident:ident
        ),* $(,)?
    ) => {
        $(
            pyrust_builtin_mod_def!($(#[cfg($($cfg)*)])* $(@$flat)? $($py_name as)? $ident);
        )*

        /// One row per module declared here: its Python-level name and its
        /// `REGS` slice.  The registry sorts these rows by name at compile
        /// time and reads a module's slice only once one of its callables
        /// is looked up, so a new entry in this macro is lazily registered
        /// with no further wiring.
        pub(crate) static MODULE_REGS: &[ModuleRegs] = &[
            $(
                $(#[cfg($($cfg)*)])*
                ModuleRegs {
                    name: pyrust_builtin_mod_name!($($py_name as)? $ident),
                    regs: pyrust_builtin_mod_regs!($(@$flat)? $ident),
                },
            )*
        ];

        /// Resolve `import name` to its built-in module value, if any.
        /// Replaces the hand-maintained `match name { "math" => …, … }`
        /// previously sitting inside `env.rs::load_module`.
        pub fn load_builtin_module(name: &str) -> Option<Value> {
            $(
                $(#[cfg($($cfg)*)])*
                {
                    if name == pyrust_builtin_mod_name!($($py_name as)? $ident) {
                        #[cfg(test)]
                        record_builtin_module_load(pyrust_builtin_mod_name!($($py_name as)? $ident));
                        return Some($ident::module());
                    }
                }
            )*
            if let Some(m) = asyncio_submodules::load_builtin_module(name) {
                return Some(m);
            }
            if let Some(m) = encodings_codecs::load_builtin_module(name) {
                return Some(m);
            }
            internal_shims::load_builtin_module(name)
        }

        /// Return `true` when `name` is a built-in module declared in
        /// `pyrust_builtin_modules!` without allocating a module object.
        pub fn is_builtin_module(name: &str) -> bool {
            $(
                $(#[cfg($($cfg)*)])*
                {
                    if name == pyrust_builtin_mod_name!($($py_name as)? $ident) {
                        return true;
                    }
                }
            )*
            asyncio_submodules::is_builtin_module(name)
                || encodings_codecs::is_builtin_module(name)
                || internal_shims::is_builtin_module(name)
        }

        /// Return `true` when `name` is a built-in package (matches CPython
        /// 3.12 stdlib packages shipped as built-in modules in PyRust, plus
        /// any parent of a dotted built-in module except `os`).
        pub fn is_builtin_package(name: &str) -> bool {
            if name == "os" {
                return false;
            }
            if matches!(
                name,
                "asyncio"
                    | "collections"
                    | "email"
                    | "html"
                    | "http"
                    | "importlib"
                    | "json"
                    | "logging"
                    | "re"
                    | "sqlite3"
                    | "tomllib"
                    | "unittest"
                    | "urllib"
                    | "venv"
                    | "wsgiref"
                    | "xmlrpc"
                    | "zipfile"
                    | "zoneinfo"
            ) {
                return true;
            }
            $(
                $(#[cfg($($cfg)*)])*
                {
                    if let Some(rest) = pyrust_builtin_mod_name!($($py_name as)? $ident).strip_prefix(name)
                        && rest.starts_with('.')
                    {
                        return true;
                    }
                }
            )*
            false
        }

        /// Post-import hook dispatcher.  Dispatches to the freshly imported
        /// module's native `post_load_init` (every stdlib module is 100%
        /// native Rust; no Python source is ever exec'd onto a module).
        /// Called once from `env.rs::load_module` immediately after the
        /// module lands in `module_cache`.
        pub(crate) fn post_load_dispatch(
            name: &str,
            interp: &mut crate::interpreter::Interpreter,
            module: &std::rc::Rc<std::cell::RefCell<crate::value::PyModule>>,
        ) -> crate::error::Result<()> {
            if name == "sys" {
                // `zipimport` (and its `sys.path_hooks` entry) is installed
                // the first time a script could observe it, not on every
                // startup (issue #3293); see `post_load_deferred`.
                module.borrow().set_deferred_init(true);
                return Ok(());
            }
            if name == "py_compile" {
                let module_val = Value::py_module(std::rc::Rc::clone(module));
                py_compile::prepare_module(interp, &module_val);
                return Ok(());
            }
            if name == "site" {
                let module_val = Value::py_module(std::rc::Rc::clone(module));
                return site::post_load_init(interp, &module_val);
            }
            if name == "warnings" {
                return warnings::post_load_init(interp);
            }
            match name {
                "functools" => return functools::post_load_init(interp, module),
                "os" => return os::post_load_init(interp, module),
                "nntplib" => return nntplib::post_load_init(interp, module),
                "numbers" => return numbers::post_load_init(interp, module),
                "collections" => return collections::post_load_init(interp, module),
                "enum" => return enum_mod::post_load_init(interp, module),
                "collections.abc" => return collections_abc::post_load_init(interp, module),
                "selectors" => return selectors::post_load_init(interp, module),
                "array" => return array::post_load_init(interp, module),
                "string" => return string::post_load_init(interp, module),
                "html" => return html::post_load_init(interp, module),
                "_markupbase" => return _markupbase::post_load_init(interp, module),
                "html.parser" => return html_parser::post_load_init(interp, module),
                "quopri" => return quopri::post_load_init(interp, module),
                "base64" => return base64::post_load_init(interp, module),
                "textwrap" => return textwrap::post_load_init(interp, module),
                "_random" => return _random::post_load_init(interp, module),
                "random" => return random::post_load_init(interp, module),
                "secrets" => return secrets::post_load_init(interp, module),
                "_bz2" => return _bz2::post_load_init(interp, module),
                "bz2" => return bz2::post_load_init(interp, module),
                "gzip" => return gzip::post_load_init(interp, module),
                "_lzma" => return _lzma::post_load_init(interp, module),
                "lzma" => return lzma::post_load_init(interp, module),
                "zipfile" => return zipfile::post_load_init(interp, module),
                "zipfile._path" => return zipfile_path::post_load_init(interp, module),
                "zipfile._path.glob" => return zipfile_path_glob::post_load_init(interp, module),
                "tarfile" => return tarfile::post_load_init(interp, module),
                "telnetlib" => return telnetlib::post_load_init(interp, module),
                "tomllib" => return tomllib::post_load_init(interp, module),
                "tomllib._types" => return tomllib_types::post_load_init(interp, module),
                "tomllib._re" => return tomllib_re::post_load_init(interp, module),
                "tomllib._parser" => return tomllib_parser::post_load_init(interp, module),
                "re" => return re_mod::post_load_init(interp, module),
                "re._constants" => return re_constants::post_load_init(interp, module),
                "re._casefix" => return re_casefix::post_load_init(interp, module),
                "re._parser" => return re_parser::post_load_init(interp, module),
                "re._compiler" => return re_compiler::post_load_init(interp, module),
                "sre_constants" => return sre_constants::post_load_init(interp, module),
                "sre_parse" => return sre_parse::post_load_init(interp, module),
                "sre_compile" => return sre_compile::post_load_init(interp, module),
                "audioop" => return audioop::post_load_init(interp, module),
                "aifc" => return aifc::post_load_init(interp, module),
                "sunau" => return sunau::post_load_init(interp, module),
                "difflib" => return difflib::post_load_init(interp, module),
                "gettext" => return gettext::post_load_init(interp, module),
                "locale" => return locale::post_load_init(interp, module),
                "configparser" => return configparser::post_load_init(interp, module),
                "urllib.parse" => return urllib_parse::post_load_init(interp, module),
                "urllib.request" => return urllib_request::post_load_init(interp, module),
                "urllib.robotparser" => return urllib_robotparser::post_load_init(interp, module),
                "dis" => return dis::post_load_init(interp, module),
                "traceback" => return traceback::post_load_init(interp, module),
                "imghdr" => return imghdr::post_load_init(interp, module),
                "inspect" => return inspect::post_load_init(interp, module),
                "subprocess" => return subprocess::post_load_init(interp, module),
                "threading" => return threading::post_load_init(interp, module),
                "queue" => return queue::post_load_init(interp, module),
                "_socket" => return _socket::post_load_init(interp, module),
                "sndhdr" => return sndhdr::post_load_init(interp, module),
                "socket" => return socket::post_load_init(interp, module),
                "ipaddress" => return ipaddress::post_load_init(interp, module),
                "socketserver" => return socketserver::post_load_init(interp, module),
                "pipes" => return pipes::post_load_init(interp, module),
                "pkgutil" => return pkgutil::post_load_init(interp, module),
                "runpy" => return runpy::post_load_init(interp, module),
                "rlcompleter" => return rlcompleter::post_load_init(interp, module),
                "_queue" => return _queue::post_load_init(interp, module),
                "_multibytecodec" => return _multibytecodec::post_load_init(interp, module),
                "typing" => return typing::post_load_init(interp, module),
                "dataclasses" => return dataclasses::post_load_init(interp, module),
                "_locale" => return _locale::post_load_init(interp, module),
                "_signal" => return _signal::post_load_init(interp, module),
                "signal" => return signal::post_load_init(interp, module),
                "uu" => return uu::post_load_init(interp, module),
                "uuid" => return uuid::post_load_init(interp, module),
                "http" => return http::post_load_init(interp, module),
                "http.client" => return http_client::post_load_init(interp, module),
                "http.server" => return http_server::post_load_init(interp, module),
                "http.cookiejar" => return http_cookiejar::post_load_init(interp, module),
                "copyreg" => return copyreg::post_load_init(interp, module),
                "types" => return types::post_load_init(interp, module),
                "graphlib" => return graphlib::post_load_init(interp, module),
                "calendar" => return calendar::post_load_init(interp, module),
                "pprint" => return pprint::post_load_init(interp, module),
                "platform" => return platform::post_load_init(interp, module),
                "csv" => return csv::post_load_init(interp, module),
                "sqlite3" => return sqlite3::post_load_init(interp, module),
                "sqlite3.dbapi2" => return sqlite3_dbapi2::post_load_init(interp, module),
                "sqlite3.__main__" => return sqlite3_main::post_load_init(interp, module),
                "fractions" => return fractions::post_load_init(interp, module),
                "decimal" => return decimal::post_load_init(interp, module),
                "datetime" => return datetime::post_load_init(interp, module),
                "zoneinfo" => return zoneinfo::post_load_init(interp, module),
                "zoneinfo._common" => return zoneinfo_common::post_load_init(interp, module),
                "zoneinfo._tzpath" => return zoneinfo_tzpath::post_load_init(interp, module),
                "zoneinfo._zoneinfo" => return zoneinfo_zoneinfo::post_load_init(interp, module),
                "email._parseaddr" => return email_parseaddr::post_load_init(interp, module),
                "email.utils" => return email_utils::post_load_init(interp, module),
                "email.header" => return email_header::post_load_init(interp, module),
                "email._policybase" => return email_policybase::post_load_init(interp, module),
                "email.policy" => return email_policy::post_load_init(interp, module),
                "email.message" => return email_message::post_load_init(interp, module),
                "email.parser" => return email_parser::post_load_init(interp, module),
                "tokenize" => return tokenize::post_load_init(interp, module),
                "ast" => return ast::post_load_init(interp, module),
                "contextvars" => return contextvars::post_load_init(interp, module),
                #[cfg(unix)]
                "posix" => return posix::post_load_init(interp, module),
                "importlib" => return importlib::post_load_init(interp, module),
                "importlib._abc" => return importlib_private_abc::post_load_init(interp, module),
                "importlib.abc" => return importlib_abc::post_load_init(interp, module),
                "importlib.machinery" => {
                    return importlib_machinery::post_load_init(interp, module);
                }
                "importlib.util" => return importlib_util::post_load_init(interp, module),
                "importlib.resources.abc" => {
                    return importlib_resources_abc::post_load_init(interp, module);
                }
                "importlib.resources.readers" => {
                    return importlib_resources_readers::post_load_init(interp, module);
                }
                "importlib.resources.simple" => {
                    return importlib_resources_simple::post_load_init(interp, module);
                }
                "importlib.resources" => {
                    return importlib_resources::post_load_init(interp, module);
                }
                "importlib.resources._adapters" => {
                    return importlib_resources_adapters::post_load_init(interp, module);
                }
                "importlib.resources._common" => {
                    return importlib_resources_common::post_load_init(interp, module);
                }
                "importlib.resources._legacy" => {
                    return importlib_resources_legacy::post_load_init(interp, module);
                }
                "importlib.readers" => return importlib_readers::post_load_init(interp, module),
                "importlib.simple" => return importlib_simple::post_load_init(interp, module),
                "importlib.metadata" => return importlib_metadata::post_load_init(interp, module),
                "importlib.metadata._adapters" => {
                    return importlib_metadata_adapters::post_load_init(interp, module);
                }
                "importlib.metadata._collections" => {
                    return importlib_metadata_collections::post_load_init(interp, module);
                }
                "importlib.metadata._functools" => {
                    return importlib_metadata_functools::post_load_init(interp, module);
                }
                "importlib.metadata._itertools" => {
                    return importlib_metadata_itertools::post_load_init(interp, module);
                }
                "importlib.metadata._meta" => {
                    return importlib_metadata_meta::post_load_init(interp, module);
                }
                "importlib.metadata._text" => {
                    return importlib_metadata_text::post_load_init(interp, module);
                }
                "_imp" => return _imp::post_load_init(interp, module),
                "_frozen_importlib" => return _frozen_importlib::post_load_init(interp, module),
                "_frozen_importlib_external" => {
                    return _frozen_importlib_external::post_load_init(interp, module);
                }
                "encodings" => return encodings::post_load_init(interp, module),
                "encodings.punycode" => return encodings_punycode::post_load_init(interp, module),
                "encodings.idna" => return encodings_idna::post_load_init(interp, module),
                "_compression" => return _compression::post_load_init(interp, module),
                "weakref" => return weakref::post_load_init(interp, module),
                "logging" => return logging::post_load_init(interp, module),
                "logging.handlers" => return logging_handlers::post_load_init(interp, module),
                "logging.config" => return logging_config::post_load_init(interp, module),
                "unittest" => return unittest::post_load_init(interp, module),
                "doctest" => return doctest::post_load_init(interp, module),
                "unittest.mock" => return unittest_mock::post_load_init(interp, module),
                "argparse" => return argparse::post_load_init(interp, module),
                "_pickle" => return _pickle::post_load_init(interp, module),
                "pickle" => return pickle::post_load_init(interp, module),
                "json" => return json::post_load_init(interp, module),
                "json.scanner" => return json_scanner::post_load_init(interp, module),
                "json.decoder" => return json_decoder::post_load_init(interp, module),
                "json.encoder" => return json_encoder::post_load_init(interp, module),
                "wsgiref.simple_server" => {
                    return wsgiref_simple_server::post_load_init(interp, module);
                }
                "wsgiref.validate" => return wsgiref_validate::post_load_init(interp, module),
                "wsgiref.types" => return wsgiref_types::post_load_init(interp, module),
                "tracemalloc" => return tracemalloc::post_load_init(interp, module),
                "xdrlib" => return xdrlib::post_load_init(interp, module),
                "xmlrpc.client" => return xmlrpc_client::post_load_init(interp, module),
                "xmlrpc.server" => return xmlrpc_server::post_load_init(interp, module),
                "ssl" => return ssl::post_load_init(interp, module),
                "_ssl" => return _ssl::post_load_init(interp, module),
                "email.errors" => return email_errors::post_load_init(interp, module),
                "email._encoded_words" => {
                    return email_encoded_words::post_load_init(interp, module);
                }
                "email._header_value_parser" => {
                    return email_header_value_parser::post_load_init(interp, module);
                }
                "email.contentmanager" => {
                    return email_contentmanager::post_load_init(interp, module);
                }
                "email.headerregistry" => {
                    return email_headerregistry::post_load_init(interp, module);
                }
                "email.mime.base" => return email_mime_base::post_load_init(interp, module),
                "email.mime.nonmultipart" => {
                    return email_mime_nonmultipart::post_load_init(interp, module);
                }
                "email.mime.multipart" => {
                    return email_mime_multipart::post_load_init(interp, module);
                }
                "email.mime.text" => return email_mime_text::post_load_init(interp, module),
                "email.mime.application" => {
                    return email_mime_application::post_load_init(interp, module);
                }
                "email.mime.audio" => return email_mime_audio::post_load_init(interp, module),
                "email.mime.image" => return email_mime_image::post_load_init(interp, module),
                "email.mime.message" => return email_mime_message::post_load_init(interp, module),
                "mailbox" => return mailbox::post_load_init(interp, module),
                "mailcap" => return mailcap::post_load_init(interp, module),
                "pyexpat" => return pyexpat::post_load_init(interp, module),
                "xml.parsers.expat" => return xml_parsers_expat::post_load_init(interp, module),
                "xml.sax" => return xml_sax::post_load_init(interp, module),
                "xml.sax._exceptions" => {
                    return xml_sax_exceptions::post_load_init(interp, module);
                }
                "xml.sax.xmlreader" => return xml_sax_xmlreader::post_load_init(interp, module),
                "xml.sax.saxutils" => return xml_sax_saxutils::post_load_init(interp, module),
                "xml.sax.expatreader" => return xml_sax_expatreader::post_load_init(interp, module),
                "xml.dom" => return xml_dom::post_load_init(interp, module),
                "xml.dom.minicompat" => return xml_dom_minicompat::post_load_init(interp, module),
                "xml.dom.xmlbuilder" => return xml_dom_xmlbuilder::post_load_init(interp, module),
                "xml.dom.minidom" => return xml_dom_minidom::post_load_init(interp, module),
                "xml.dom.expatbuilder" => {
                    return xml_dom_expatbuilder::post_load_init(interp, module);
                }
                "xml.dom.pulldom" => return xml_dom_pulldom::post_load_init(interp, module),
                "xml.etree.ElementPath" => {
                    return xml_etree_elementpath::post_load_init(interp, module);
                }
                "xml.etree.ElementTree" => {
                    return xml_etree_elementtree::post_load_init(interp, module);
                }
                "xml.etree.ElementInclude" => {
                    return xml_etree_elementinclude::post_load_init(interp, module);
                }
                "xml.etree.cElementTree" => {
                    return xml_etree_celementtree::post_load_init(interp, module);
                }
                "chunk" => return chunk::post_load_init(interp, module),
                "codecs" => return codecs::post_load_init(interp, module),
                "asyncio" => return asyncio::post_load_init(interp, module),
                "asyncio.__main__" => return asyncio_main::post_load_init(interp, module),
                "_pyrust_cli" => return _pyrust_cli::post_load_init(interp, module),
                "asyncio.proactor_events" => {
                    return asyncio_proactor_events::post_load_init(interp, module);
                }
                "asyncio.windows_events" => {
                    return asyncio_windows_events::post_load_init(interp, module);
                }
                "asyncio.windows_utils" => {
                    return asyncio_windows_utils::post_load_init(interp, module);
                }
                "asyncio.unix_events" => {
                    return asyncio_unix_events::post_load_init(interp, module);
                }
                #[cfg(unix)]
                "dbm.gnu" => return dbm_gnu::post_load_init(interp, module),
                #[cfg(unix)]
                "dbm.ndbm" => return dbm_ndbm::post_load_init(interp, module),
                "ftplib" => return ftplib::post_load_init(interp, module),
                "smtplib" => return smtplib::post_load_init(interp, module),
                "poplib" => return poplib::post_load_init(interp, module),
                "imaplib" => return imaplib::post_load_init(interp, module),
                "_ctypes" => return _ctypes::post_load_init(interp, module),
                "ctypes._aix" => return ctypes_aix::post_load_init(interp, module),
                "ctypes._endian" => return ctypes_endian::post_load_init(interp, module),
                "ctypes.macholib.dylib" => {
                    return ctypes_macholib_dylib::post_load_init(interp, module);
                }
                "ctypes.macholib.framework" => {
                    return ctypes_macholib_framework::post_load_init(interp, module);
                }
                "ctypes.macholib.dyld" => {
                    return ctypes_macholib_dyld::post_load_init(interp, module);
                }
                "ctypes" => return ctypes::post_load_init(interp, module),
                "ctypes.wintypes" => return ctypes_wintypes::post_load_init(interp, module),
                "_osx_support" => return _osx_support::post_load_init(interp, module),
                "_aix_support" => return _aix_support::post_load_init(interp, module),
                "concurrent.futures.thread" => {
                    return concurrent_futures_thread::post_load_init(interp, module);
                }
                "concurrent.futures.process" => {
                    return concurrent_futures_process::post_load_init(interp, module);
                }
                "concurrent.futures" => {
                    return concurrent_futures::post_load_init(interp, module);
                }
                "venv" => return venv::post_load_init(interp, module),
                "ensurepip.__main__" => return ensurepip_main::post_load_init(interp, module),
                "ensurepip._uninstall" => {
                    return ensurepip_uninstall::post_load_init(interp, module);
                }
                "webbrowser" => return webbrowser::post_load_init(interp, module),
                "crypt" => return crypt::post_load_init(interp, module),
                #[cfg(unix)]
                "curses" => return curses::post_load_init(interp, module),
                #[cfg(unix)]
                "curses.has_key" => return curses_has_key::post_load_init(interp, module),
                #[cfg(unix)]
                "curses.panel" => return curses_panel::post_load_init(interp, module),
                #[cfg(unix)]
                "nis" => return nis::post_load_init(interp, module),
                #[cfg(unix)]
                "ossaudiodev" => return ossaudiodev::post_load_init(interp, module),
                #[cfg(unix)]
                "spwd" => return spwd::post_load_init(interp, module),
                "multiprocessing.util" => {
                    return multiprocessing_util::post_load_init(interp, module);
                }
                "multiprocessing.process" => {
                    return multiprocessing_process::post_load_init(interp, module);
                }
                "multiprocessing.connection" => {
                    return multiprocessing_connection::post_load_init(interp, module);
                }
                "multiprocessing.queues" => {
                    return multiprocessing_queues::post_load_init(interp, module);
                }
                "multiprocessing.synchronize" => {
                    return multiprocessing_synchronize::post_load_init(interp, module);
                }
                "multiprocessing.spawn" => {
                    return multiprocessing_spawn::post_load_init(interp, module);
                }
                "multiprocessing.context" => {
                    return multiprocessing_context::post_load_init(interp, module);
                }
                "multiprocessing.shared_memory" => {
                    return multiprocessing_shared_memory::post_load_init(interp, module);
                }
                "multiprocessing.sharedctypes" => {
                    return multiprocessing_sharedctypes::post_load_init(interp, module);
                }
                "multiprocessing.reduction" => {
                    return multiprocessing_reduction::post_load_init(interp, module);
                }
                "multiprocessing.managers" => {
                    return multiprocessing_managers::post_load_init(interp, module);
                }
                "multiprocessing.pool" => {
                    return multiprocessing_pool::post_load_init(interp, module);
                }
                "multiprocessing.dummy" => {
                    return multiprocessing_dummy::post_load_init(interp, module);
                }
                "multiprocessing.forkserver" => {
                    return multiprocessing_forkserver::post_load_init(interp, module);
                }
                "multiprocessing" => {
                    return multiprocessing::post_load_init(interp, module);
                }
                "asyncio.sslproto" => {
                    return asyncio_sslproto::post_load_init(interp, module);
                }
                "_py_abc" => return _py_abc::post_load_init(interp, module),
                "_pylong" => return _pylong::post_load_init(interp, module),
                "cgi" => return cgi::post_load_init(interp, module),
                "cgitb" => return cgitb::post_load_init(interp, module),
                "wsgiref.headers" => return wsgiref_headers::post_load_init(interp, module),
                "concurrent.futures._base" => {
                    return concurrent_futures_base::post_load_init(interp, module);
                }
                #[cfg(windows)]
                "_msi" => return _msi::post_load_init(interp, module),
                #[cfg(windows)]
                "msilib" => return msilib::post_load_init(interp, module),
                #[cfg(windows)]
                "msilib.schema" => return msilib_schema::post_load_init(interp, module),
                #[cfg(windows)]
                "msilib.sequence" => return msilib_sequence::post_load_init(interp, module),
                #[cfg(windows)]
                "msilib.text" => return msilib_text::post_load_init(interp, module),
                _ => {}
            }
            if asyncio_submodules::post_load_init(name, interp, module)? {
                return Ok(());
            }
            if encodings_codecs::post_load_init(name, interp, module)? {
                return Ok(());
            }
            if internal_shims::post_load_init(name, interp, module)? {
                return Ok(());
            }
            Ok(())
        }
    };
}

// The single source of truth for the set of built-in modules pyrust
// ships.  To add a new module:
//   1. Drop the body file under `bodies/<ident>.rs`.
//   2. Add one line here.
// That's it — `env.rs`, `builtin_registry.rs`, and the body file itself
// need no name knowledge beyond what's declared on this line.
/// The docstring of a native-Rust callable (`cmd.Cmd.do_help`), by registry
/// name.  The `pyrust_module!` callables carry no `__doc__` of their own;
/// modules whose behaviour depends on docstrings (`cmd`'s `help`) register
/// them here so the callable's `__doc__` reads back what CPython shows.
/// `None`: no registered docs for this callable; `Some(None)`: registered, with
/// no docstring.
pub(crate) fn native_callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    #[cfg(windows)]
    if let Some(doc) = _wmi::native_doc(registry_key) {
        return Some(doc);
    }
    cmd::native_doc(registry_key)
        .or_else(|| shutil::native_doc(registry_key))
        .or_else(|| base64::native_doc(registry_key))
        .or_else(|| textwrap::native_doc(registry_key))
        .or_else(|| bz2::native_doc(registry_key))
        .or_else(|| io::native_doc(registry_key))
        .or_else(|| _signal::native_doc(registry_key))
        .or_else(|| collections::native_doc(registry_key))
        .or_else(|| mimetypes::native_doc(registry_key))
        .or_else(|| timeit::native_doc(registry_key))
        .or_else(|| codeop::native_doc(registry_key))
        .or_else(|| code::native_doc(registry_key))
        .or_else(|| sysconfig::native_doc(registry_key))
        .or_else(|| heapq::native_doc(registry_key))
        .or_else(|| pprint::native_doc(registry_key))
        .or_else(|| html_parser::native_doc(registry_key))
        .or_else(|| _markupbase::native_doc(registry_key))
        .or_else(|| tempfile::native_doc(registry_key))
        .or_else(|| gzip::native_doc(registry_key))
        .or_else(|| lzma::native_doc(registry_key))
        .or_else(|| zipfile::native_doc(registry_key))
        .or_else(|| tarfile::native_doc(registry_key))
        .or_else(|| tomllib::native_doc(registry_key))
        .or_else(|| re_mod::native_doc(registry_key))
        .or_else(|| difflib::native_doc(registry_key))
        .or_else(|| gettext::native_doc(registry_key))
        .or_else(|| locale::native_doc(registry_key))
        .or_else(|| _locale::native_doc(registry_key))
        .or_else(|| configparser::native_doc(registry_key))
        .or_else(|| urllib_parse::native_doc(registry_key))
        .or_else(|| urllib_request::native_doc(registry_key))
        .or_else(|| dis::native_doc(registry_key))
        .or_else(|| traceback::native_doc(registry_key))
        .or_else(|| imghdr::native_doc(registry_key))
        .or_else(|| inspect::native_doc(registry_key))
        .or_else(|| subprocess::native_doc(registry_key))
        .or_else(|| threading::native_doc(registry_key))
        .or_else(|| queue::native_doc(registry_key))
        .or_else(|| _queue::native_doc(registry_key))
        .or_else(|| _socket::native_doc(registry_key))
        .or_else(|| sndhdr::native_doc(registry_key))
        .or_else(|| socket::native_doc(registry_key))
        .or_else(|| socketserver::native_doc(registry_key))
        .or_else(|| pkgutil::native_doc(registry_key))
        .or_else(|| runpy::native_doc(registry_key))
        .or_else(|| rlcompleter::native_doc(registry_key))
        .or_else(|| typing::native_doc(registry_key))
        .or_else(|| dataclasses::native_doc(registry_key))
        .or_else(|| email_parseaddr::native_doc(registry_key))
        .or_else(|| email_utils::native_doc(registry_key))
        .or_else(|| email_header::native_doc(registry_key))
        .or_else(|| email_policybase::native_doc(registry_key))
        .or_else(|| email_policy::native_doc(registry_key))
        .or_else(|| email_message::native_doc(registry_key))
        .or_else(|| email_parser::native_doc(registry_key))
        .or_else(|| email::native_doc(registry_key))
        .or_else(|| datetime::native_doc(registry_key))
        .or_else(|| http_client::native_doc(registry_key))
        .or_else(|| http_server::native_doc(registry_key))
        .or_else(|| ipaddress::native_doc(registry_key))
        .or_else(|| zoneinfo::native_doc(registry_key))
        .or_else(|| _pickle::native_doc(registry_key))
        .or_else(|| pickle::native_doc(registry_key))
        .or_else(|| ast::native_doc(registry_key))
        .or_else(|| sqlite3::native_doc(registry_key))
        .or_else(|| sqlite3_main::native_doc(registry_key))
        .or_else(|| logging::native_doc(registry_key))
        .or_else(|| weakref::native_doc(registry_key))
        .or_else(|| argparse::native_doc(registry_key))
        .or_else(|| codecs::native_doc(registry_key))
        .or_else(|| asyncio_windows_events::native_doc(registry_key))
        .or_else(|| asyncio_windows_utils::native_doc(registry_key))
        // `unittest.mock` first: `unittest`'s provider claims every
        // `unittest.*` key.
        .or_else(|| unittest_mock::native_doc(registry_key))
        .or_else(|| unittest::native_doc(registry_key))
        .or_else(|| doctest::native_doc(registry_key))
}

/// Constant function attributes of native callables, looked up by registry
/// name: the attributes the Python source sets on its functions
/// (`shutil.rmtree.avoids_symlink_attacks`, ...).
pub(crate) fn native_callable_attr(registry_key: &str, name: &str) -> Option<Value> {
    #[cfg(windows)]
    if let Some(value) = _wmi::native_attr(registry_key, name) {
        return Some(value);
    }
    shutil::native_attr(registry_key, name)
        .or_else(|| email_parseaddr::native_attr(registry_key, name))
        .or_else(|| email_utils::native_attr(registry_key, name))
        .or_else(|| email_header::native_attr(registry_key, name))
        .or_else(|| email_policybase::native_attr(registry_key, name))
        .or_else(|| email_policy::native_attr(registry_key, name))
        .or_else(|| email_message::native_attr(registry_key, name))
        .or_else(|| email_parser::native_attr(registry_key, name))
        .or_else(|| email::native_attr(registry_key, name))
        .or_else(|| inspect::native_attr(registry_key, name))
        .or_else(|| typing::native_attr(registry_key, name))
        .or_else(|| os::native_attr(registry_key, name))
}

pyrust_builtin_modules! {
    math,
    sys,
    errno,
    @flat builtins,
    // Cross-platform path modules (issue #3245): pure native Rust, importable
    // on ALL platforms matching CPython 3.12. Must precede `os`.
    genericpath,
    posixpath,
    ntpath,
    nturl2path,
    // `os` aliases `os.path` (and `sys.modules["os.path"]`) to `ntpath` on
    // Windows and `posixpath` on POSIX via `os::post_load_init` (#3907).
    os,
    // Generation-bound factory callables and dynamic helper classes are
    // installed after the fresh module enters this Interpreter's import cache.
    functools,
    // `operator` (issues #2514, #3364): 100% native Rust in `bodies/operator.rs`;
    // dunder aliases, `index` and `__module__` are wired by its
    // `prepare_module` hook, with no Python-source injection.
    operator,
    itertools,
    // `collections` (issue #3500): 100% native Rust in `bodies/collections.rs`;
    // the `_collections_abc` bases, class aliases and namespace are wired by
    // its `post_load_init` hook, with no Python-source injection.
    collections,
    // `collections.abc` (issue #3480): 100% native Rust in
    // `bodies/collections_abc.rs`; the canonical ABCs are wired by its
    // `post_load_init` hook, with no Python-source injection.
    "collections.abc" as collections_abc,
    // native `IOBase` family plus `StringIO` / `BytesIO` (issue #3342).
    io,
    // `typing` (issues #2516, #3553): 100% native Rust in `bodies/typing.rs`;
    // the module namespace is assembled by its `post_load_init` hook, with no
    // Python-source injection.
    typing,
    // `copy` (issues #2958, #3346): 100% native Rust in `bodies/copy.rs`; the
    // reduction reconstruction (`copy._reconstruct`) lives in
    // `bodies/copy/reconstruct.rs`, with no Python-source injection.
    copy,
    pathlib,
    // `string` (issues #2515, #3401): 100% native Rust in `bodies/string.rs`;
    // `Template.flags` / `Template.pattern` and the `_string` / `_re` /
    // `_ChainMap` imports are wired by its `post_load_init` hook, with no
    // Python-source injection.
    string,
    // `contextlib`: implemented 100% natively in Rust (issue #3388) — the ABCs,
    // decorators, `ExitStack` / `AsyncExitStack`, and every context manager.
    contextlib,
    "__future__" as future,
    warnings,
    // 100% native-Rust Python 3.12 `json` package (issues #2620, #3413): the
    // `JSONEncoder` / `JSONDecoder` / `JSONDecodeError` classes live in
    // `json.encoder` / `json.decoder` and are re-exported by `post_load_init`.
    json,
    // 100% native-Rust Python 3.12 `asyncio` (issues #2281, #3154, #3254):
    // event loop, streams, transports/protocols, TLS, Runner, subprocesses,
    // and 26 `asyncio.*` submodules.
    asyncio,
    "asyncio.__main__" as asyncio_main,
    // `asyncio.proactor_events` (issue #3898): the proactor transports and
    // `BaseProactorEventLoop`; imports on every platform.
    "asyncio.proactor_events" as asyncio_proactor_events,
    // `asyncio.windows_events` / `asyncio.windows_utils` (issue #3898):
    // registered everywhere so non-Windows imports raise CPython's
    // `ImportError('win32 only')` rather than `ModuleNotFoundError`.
    "asyncio.windows_events" as asyncio_windows_events,
    "asyncio.windows_utils" as asyncio_windows_utils,
    // `asyncio.unix_events` (issue #3982): registered everywhere so Windows
    // imports raise CPython's `ImportError('Signals are not really supported on Windows')`
    // while Unix exposes `_UnixSelectorEventLoop`, child watchers, and
    // `_UnixDefaultEventLoopPolicy`.
    "asyncio.unix_events" as asyncio_unix_events,
    // `abc` (issues #2612, #3293): native Rust `ABCMeta`, `ABC`,
    // `abstractmethod`, … — no Python source is compiled at import.
    abc,
    // `dataclasses` (issues #2610, #3554): 100% native Rust in
    // `bodies/dataclasses.rs` (+ `bodies/dataclasses/`) — `@dataclass` and its
    // generated methods, `field`, `Field`, `InitVar`, `KW_ONLY`, `MISSING`,
    // `fields`, `asdict`, `astuple`, `make_dataclass`, `replace`; the module
    // namespace is wired by its `post_load_init` hook, with no Python-source
    // injection.
    dataclasses,
    // `enum` (issues #2611, #3501): 100% native Rust in `bodies/enum_mod.rs`
    // (+ `bodies/enum/`) — `EnumType`, `Enum`, `IntEnum`, `StrEnum`, `Flag`,
    // `IntFlag`, `auto`, `verify`, … built by its `post_load_init` hook, with
    // no Python-source injection.  The Rust ident is `enum_mod` because `enum`
    // is a keyword; its Python-level name is `enum`.
    "enum" as enum_mod,
    // `re` (issues #2625, #3664): `compile`, `match` / `search` / `findall` /
    // `sub` / `split`, `Pattern` / `Match`, `RegexFlag`, `Scanner` and `error`,
    // implemented 100% natively in Rust (`re_mod.rs` + `bodies/re/`: a port of
    // `re/_parser.py` and a backtracking matcher with `_sre`'s semantics); no
    // Python-source injection.  The Rust ident is `re_mod` because `re` is a
    // keyword; its Python-level name is `re`.
    "re" as re_mod,
    // `re` internal submodules and deprecated `sre_*` aliases (issue #3973):
    // 100% native Rust ports of CPython 3.12.3's `Lib/re/_constants.py`,
    // `_casefix.py`, `_parser.py`, `_compiler.py`, and `Lib/sre_*.py`.
    "re._constants" as re_constants,
    "re._casefix" as re_casefix,
    "re._parser" as re_parser,
    "re._compiler" as re_compiler,
    sre_constants,
    sre_parse,
    sre_compile,
    // `types` — the type objects for runtime objects without a built-in name
    // binding (`NoneType`, `FunctionType`, `MappingProxyType`, …).  100%
    // native Rust in `types.rs` (issue #3460): the type-object constants, the
    // class-creation helpers, `DynamicClassAttribute`, `coroutine` and
    // `SimpleNamespace`, with no Python-source injection.
    types,
    // `random` (issues #2785, #3494): 100% native Rust in `random.rs`
    // (+ `random/`) — `Random` over the `_random` MT19937 core, `SystemRandom`
    // and the module-level functions bound to `_inst`; `post_load_init` links
    // the `_random.Random` base.  No Python-source injection.
    random,
    // `_random` (issue #3494): the native MT19937 `Random` core
    // (`Modules/_randommodule.c`) that `random.Random` subclasses.
    _random,
    // `time` (issue #2787): native clock / sleep functions and the libc-backed
    // calendar conversions; `struct_time` is a native `pyrust_struct_seq!`
    // type (issue #3307) — no Python body.
    time,
    // `telnetlib` (issue #3999): 100% native-Rust Python 3.12.3 PEP 594 legacy
    // Telnet protocol module.
    telnetlib,
    // `textwrap` (issues #2786, #3488): 100% native Rust in `textwrap.rs`
    // (+ `textwrap/`) — `TextWrapper`, `wrap`, `fill`, `shorten`, `dedent`,
    // `indent`; no Python-source injection.
    textwrap,
    // `bisect` (issues #2784, #3310): 100% native array-bisection algorithms
    // (`bisect_left` / `bisect_right` / `insort_left` / `insort_right` plus the
    // `bisect` / `insort` aliases) in `bisect.rs`; no Python-source injection.
    bisect,
    // `heapq` (issues #2784, #3363): 100% native heap-queue algorithms
    // (`heappush` / `heappop` / `heapify` / `merge` / `nlargest` / ...) in
    // `heapq.rs`; no Python-source injection.
    heapq,
    // `pprint` (issues #2812, #3523): 100% native Rust port of CPython 3.12.3's
    // `Lib/pprint.py` (`PrettyPrinter` with its `_dispatch` table, `pprint`,
    // `pformat`, `pp`, `saferepr`, `isreadable`, `isrecursive`) in `pprint.rs`;
    // its module globals and `_dispatch` are wired by `post_load_init`, with
    // no Python-source injection.
    pprint,
    // `statistics` (issues #2811, #3472): the whole CPython 3.12.3 `statistics`
    // module — exact `_sum` / `_ss` arithmetic, the averages, medians, modes,
    // `quantiles`, measures of spread, `covariance` / `correlation` /
    // `linear_regression` and `NormalDist` — implemented 100% natively.
    statistics,
    // `csv` (issues #2808, #3340, #3400): the whole CPython 3.12 `csv` /
    // `_csv` surface — the `_csv.c` reader state machine and writer, the
    // dialect type and registry, `field_size_limit`, the `Dialect` family,
    // `DictReader` / `DictWriter` and `Sniffer` — implemented 100% natively.
    csv,
    // `decimal` (issues #2806, #3697): 100% native Rust in `bodies/decimal.rs`
    // (+ `decimal/`) — `Decimal`, `Context`, `getcontext` / `setcontext` /
    // `localcontext`, the `ROUND_*` constants and the `DecimalException`
    // hierarchy with the surface of CPython's C `_decimal`; `post_load_init`
    // builds `DecimalTuple`, the template contexts and the context variable.
    decimal,
    // `fractions` (issues #2810, #3412): 100% native Rust in
    // `bodies/fractions.rs` — the `Fraction` rational-number class over
    // `BigInt` numerator/denominator; `post_load_init` makes it a
    // `numbers.Rational` ABC subclass and restores CPython's namespace order.
    fractions,
    // `struct` (issue #3309): 100% native `error`, `Struct`, and top-level
    // functions in `struct_mod.rs`.  The Rust ident is `struct_mod` because
    // `struct` is a keyword.
    "struct" as struct_mod,
    // `array` (issues #2809, #3389): 100% native Rust in `bodies/array.rs` —
    // the `array` type, the hidden `arrayiterator`, `typecodes` and
    // `_array_reconstructor`; `post_load_init` wires `ArrayType`, the CPython
    // namespace order and the `MutableSequence` registration.
    array,
    // `datetime` (issues #2805, #3609): 100% native Rust in `datetime.rs`
    // (+ `datetime/`) — a port of CPython 3.12.3's `_datetime` C module
    // (`timedelta`, `date`, `tzinfo`, `timezone`, `time`, `datetime`);
    // `post_load_init` installs the class constants and `UTC`.  No
    // Python-source injection.
    datetime,
    // `binascii` (issues #3145, #3308): 100% native hex, Base64, CRC-32,
    // CRC-HQX, uu, and quoted-printable codecs plus `Error` / `Incomplete`
    // in `binascii.rs`; no Python-source injection.
    binascii,
    // `base64` (issues #3145, #3487): 100% native Rust in `base64.rs` (+ `base64/`) —
    // Base16, Base32, Base32hex, Base64, Base85, Ascii85 and the RFC 2045
    // legacy interface; no Python-source injection.
    base64,
    // `hashlib` (issues #3146, #3372): pure-Rust cryptographic hash primitives
    // (MD5, SHA-1, SHA-2, SHA-3/SHAKE, BLAKE2b/s, PBKDF2-HMAC, scrypt) and the
    // whole CPython 3.12 `hashlib` surface implemented 100% natively in Rust.
    hashlib,
    // `hmac` (issues #3146, #3444): the whole CPython 3.12 `hmac` surface
    // (`HMAC`, `new`, `digest`, `compare_digest`) implemented 100% natively in
    // Rust on top of the `hashlib` engine.
    hmac,
    // `secrets` (issues #3146, #3495): cryptographically strong token and
    // random helpers built on `base64`, `hmac.compare_digest`, and
    // `random.SystemRandom`, implemented 100% natively in Rust.
    secrets,
    // `traceback` (issues #3152, #3547): stack/exception extraction and
    // formatting (`FrameSummary`, `StackSummary`, `TracebackException`,
    // `format_exception`, `format_exc`, `extract_tb`, `extract_stack`, …)
    // implemented 100% natively in Rust; no Python-source injection.
    traceback,
    // `imghdr` (issue #3997): PEP 594 legacy image header detection module
    // implemented natively in Rust.
    imghdr,
    // `inspect` (issues #3152, #3696): live-object introspection predicates,
    // PEP 362 `Signature`/`Parameter`/`BoundArguments`, frame/stack/closure/
    // generator inspection, and source/docstring helpers implemented 100%
    // natively in Rust in `inspect.rs` (+ `inspect/`); no Python-source
    // injection.
    inspect,
    // `numbers` (issues #3147, #3371): PEP 3141 numeric tower ABCs (`Number`,
    // `Complex`, `Real`, `Rational`, `Integral`) implemented 100% natively in
    // Rust; no Python-source injection.
    numbers,
    // `difflib` (issues #3147, #3532): 100% native Rust in `difflib.rs`
    // (+ `difflib/`) — CPython 3.12.3's `SequenceMatcher`, `Differ`,
    // `HtmlDiff`, `unified_diff`, `context_diff`, `ndiff`, `restore`,
    // `diff_bytes`, `get_close_matches` and `Match`; `post_load_init` builds
    // `Match` and the imported aliases.  No Python-source injection.
    difflib,
    // `shlex` (issues #3147, #3356): shell-like lexical analyzer (`shlex`,
    // `split`, `join`, `quote`) implemented 100% natively in Rust.
    shlex,
    // `fnmatch` (issues #3148, #3452): Unix shell-style filename pattern
    // matching (`fnmatch`, `fnmatchcase`, `filter`, `translate`) implemented
    // 100% natively in Rust (`fnmatch.rs`).
    fnmatch,
    // `glob` (issues #3148, #3463): pathname pattern expansion (`glob`,
    // `iglob`, `escape`, `has_magic`, `glob0`, `glob1`) implemented 100%
    // natively in Rust (`glob.rs`) with a lazy `iglob`; no Python injection.
    glob,
    // `shutil` (issues #3148, #3251, #3486): high-level file/directory copy,
    // move, rmtree, archiving, `which`, `disk_usage` and `get_terminal_size`
    // implemented 100% natively in Rust (`shutil.rs`); no Python injection.
    shutil,
    // `tempfile` (issues #3148, #3529): `gettempdir*`, `mkstemp`, `mkdtemp`,
    // `mktemp`, `TemporaryFile`, `NamedTemporaryFile`, `SpooledTemporaryFile`
    // and `TemporaryDirectory` implemented 100% natively in Rust
    // (`tempfile.rs`); no Python injection.
    tempfile,
    // `argparse` (issues #3150, #3670): 100% native Rust port of CPython 3.12.3's
    // `Lib/argparse.py` (`ArgumentParser`, `Namespace`, `Action`,
    // `BooleanOptionalAction`, `FileType`, help formatters, groups, subparsers,
    // …) in `argparse.rs` (+ `argparse/`).
    argparse,
    // `urllib` (`urllib.parse`, `urllib.response`, `urllib.error`,
    // `urllib.request`) (issues #3149, #3223): RFC 3986 URL parsing/quoting,
    // response wrappers, exception hierarchy, and extensible URL opener
    // exposed as submodules on the `urllib` parent package.  `urllib.parse`
    // (issue #3545) and `urllib.request` (issue #3627) are 100% native Rust
    // in `urllib_parse.rs` / `urllib_request.rs`, wired by their
    // `post_load_init` hooks with no Python-source injection.
    "urllib.parse" as urllib_parse,
    "urllib.response" as urllib_response,
    "urllib.error" as urllib_error,
    "urllib.request" as urllib_request,
    "urllib.robotparser" as urllib_robotparser,
    urllib,
    // `html.entities`, `html.parser`, and `html` (issues #3149, #3446, #3524):
    // static HTML4 / HTML5 character reference tables in `html_entities.rs`,
    // `html` itself (`escape` / `unescape`) 100% native in `html.rs`, and the
    // streaming `HTMLParser` 100% native in `html_parser.rs` on top of the
    // native `_markupbase.ParserBase` (`_markupbase.rs`).
    "html.entities" as html_entities,
    _markupbase,
    "html.parser" as html_parser,
    html,
    // `logging` (issues #3151, #3662): 100% native Rust port of CPython 3.12.3
    // `Lib/logging/__init__.py` — levels, `Logger`/`Manager`/`PlaceHolder`/
    // `LoggerAdapter`, `LogRecord`, `Handler`/`StreamHandler`/`FileHandler`/
    // `NullHandler`/`lastResort`, `Formatter` (`%`, `{`, `$` styles)/
    // `BufferingFormatter`, `Filter`, `basicConfig`, and `captureWarnings`
    // in `logging.rs` (+ `logging/`).
    logging,
    // `unittest` (issues #3153, #3704): 100% native Rust port of CPython 3.12.3
    // `Lib/unittest/` (`TestCase`, `FunctionTestCase`, `IsolatedAsyncioTestCase`,
    // `BaseTestSuite`, `TestSuite`, `TestLoader`, `defaultTestLoader`,
    // `TestResult`, `TextTestResult`, `TextTestRunner`, `TestProgram` / `main`,
    // skipping/expectedFailure, cleanups, subTest, and `unittest.*` submodules)
    // in `unittest.rs` (+ `unittest/`).
    unittest,
    // PEP 594 legacy module implemented 100% natively in Rust (#3996).
    chunk,
    // `cmath` (issue #3185): native complex mathematical functions, constants,
    // and C99 Annex G branch-cut / special-value handling in `cmath.rs`.
    cmath,
    // PEP 594 legacy module implemented 100% natively in Rust (#3996).
    uu,
    // `uuid` (issues #3185, #3508): 100% native Rust in `bodies/uuid.rs` —
    // RFC 4122 `UUID` objects, `SafeUUID`, and the v1/v3/v4/v5 generators,
    // no Python injection.
    uuid,
    // `calendar` (issues #3185, #3522): 100% native Rust port of
    // `Lib/calendar.py` (`Day`/`Month` IntEnums, `Calendar`, `TextCalendar`,
    // `HTMLCalendar`, locale calendars), no Python injection.
    calendar,
    // `configparser` (issues #3185, #3540): 100% native Rust in
    // `configparser.rs` (+ `configparser/`) — CPython 3.12.3's INI parser
    // (`RawConfigParser`, `ConfigParser`, the interpolations, `SectionProxy`,
    // `ConverterMapping` and the `Error` hierarchy); `post_load_init` binds
    // the source's imports and bases the mapping classes on
    // `collections.abc.MutableMapping`.  No Python-source injection.
    configparser,
    // `contextvars` (issues #3184, #3461, PEP 567): 100% native Rust in
    // `bodies/contextvars.rs` — `ContextVar`, `Token`, `Context` and
    // `copy_context` with CPython's `_contextvars` semantics and a per-thread
    // current context; no Python-source injection.
    contextvars,
    // `tomllib` (issues #3184, #3531, PEP 680): 100% native Rust in
    // `tomllib.rs` (+ `tomllib/`) — the TOML 1.0.0 parser of CPython 3.12.3's
    // `Lib/tomllib/` (`loads`, `load`, `TOMLDecodeError`); `post_load_init`
    // binds the `datetime` classes.  No Python-source injection.
    tomllib,
    "tomllib._types" as tomllib_types,
    "tomllib._re" as tomllib_re,
    "tomllib._parser" as tomllib_parser,
    // `zlib` (issues #3186, #3324): 100% native pure-Rust RFC 1950/1951/1952
    // compression engine in `zlib/` plus the CPython 3.12 `error`,
    // `Compress`, and `Decompress` surfaces in `zlib.rs`; no Python-source
    // injection.
    zlib,
    // `gzip` (issues #3186, #3530): 100% native Rust in `gzip.rs` (+ `gzip/`)
    // — `GzipFile` (multi-member reads over the native `zlib` inflater),
    // `open` (binary and text modes), `compress`, `decompress` and `main`;
    // `post_load_init` binds the source's imports and bases `GzipFile` on
    // `_compression.BaseStream`.  No Python-source injection.
    gzip,
    // `bz2` (issues #3224, #3499): 100% native Rust in `bz2.rs` (+ `bz2/`) —
    // `BZ2File`, `open` (binary and text modes), `compress` and multi-stream
    // `decompress`; `post_load_init` re-exports the `_bz2` classes and bases
    // `BZ2File` on `_compression.BaseStream`.  No Python-source injection.
    bz2,
    // `_bz2` (issue #3499): `BZ2Compressor` / `BZ2Decompressor`
    // (`Modules/_bz2module.c`) over the pure-Rust `bzip2` / `libbz2-rs-sys`.
    _bz2,
    // `lzma` (issues #3224, #3537): 100% native Rust in `lzma.rs` (+ `lzma/`)
    // — `LZMAFile`, `open` (binary and text modes), `compress` and
    // multi-stream `decompress`; `post_load_init` re-exports `_lzma` and bases
    // `LZMAFile` on `_compression.BaseStream`.  No Python-source injection.
    lzma,
    // `_lzma` (issue #3537): `LZMACompressor` / `LZMADecompressor`,
    // `LZMAError`, the constants and the filter-property helpers
    // (`Modules/_lzmamodule.c`) over the pure-Rust `lzma-rust2`.
    _lzma,
    // `zipfile` (issues #3186, #3650): 100% native Rust port of CPython 3.12.3's
    // `Lib/zipfile/` in `zipfile.rs` (+ `zipfile/`) — ZIP_STORED / ZIP_DEFLATED /
    // ZIP_BZIP2 / ZIP_LZMA, ZIP64, traditional PKWARE decryption, streaming
    // `ZipExtFile` / `_ZipWriteFile`, `ZipInfo`, `ZipFile`, `PyZipFile`,
    // `CompleteDirs`, `FastLookup`, and `Path`.
    zipfile,
    "zipfile._path.glob" as zipfile_path_glob,
    "zipfile._path" as zipfile_path,
    // `tarfile` (issues #3186, #3649): 100% native Rust port of CPython 3.12.3's
    // `Lib/tarfile.py` in `tarfile.rs` (+ `tarfile/`) — USTAR / GNU / PAX
    // headers, uncompressed/gz/bz2/xz archives, streaming `_Stream`,
    // `ExFileObject`, PEP 706 extraction filters, `TarInfo`, and `TarFile`;
    // `post_load_init` wires `ExFileObject`'s `io.BufferedIOBase` base,
    // `TarFile` defaults, `open = TarFile.open`, and `ENCODING`.
    tarfile,
    // `subprocess` (issues #3187, #3548): Python 3.12 subprocess management
    // (`Popen`, `CompletedProcess`, `run`, `call`, `check_call`,
    // `check_output`, `list2cmdline`, `getstatusoutput`, `getoutput`,
    // `PIPE`/`STDOUT`/`DEVNULL`, `SubprocessError`/`CalledProcessError`/
    // `TimeoutExpired`) implemented 100% natively in Rust over
    // `std::process::Command`; no Python-source injection.
    subprocess,
    // `pickle` and `_pickle` (issues #3188, #3671): 100% native Rust port of
    // CPython 3.12.3's `Lib/pickle.py` and `Modules/_pickle.c` (`Pickler`,
    // `Unpickler`, `dump`/`dumps`, `load`/`loads`, `PickleBuffer`, protocols
    // 0-5, byte-exact output); `pickle` re-exports `_pickle` in its
    // `post_load_init`.
    _pickle,
    pickle,
    // `importlib`, `importlib.machinery`, `importlib.util`, `importlib.abc`,
    // `importlib.resources` (`.abc`, `.readers`, `.simple`), `importlib.readers`,
    // `importlib.simple`, `importlib.metadata`, and `_frozen_importlib*`
    // (issues #3189, #3244, #3493, #3505). All of them are 100% native
    // Rust.
    "importlib.machinery" as importlib_machinery,
    "importlib.util" as importlib_util,
    "importlib.resources.abc" as importlib_resources_abc,
    "importlib.resources.readers" as importlib_resources_readers,
    "importlib.resources.simple" as importlib_resources_simple,
    "importlib.resources" as importlib_resources,
    "importlib.resources._adapters" as importlib_resources_adapters,
    "importlib.resources._common" as importlib_resources_common,
    "importlib.resources._itertools" as importlib_resources_itertools,
    "importlib.resources._legacy" as importlib_resources_legacy,
    "importlib.readers" as importlib_readers,
    "importlib.simple" as importlib_simple,
    "importlib._abc" as importlib_private_abc,
    "importlib.abc" as importlib_abc,
    "importlib.metadata" as importlib_metadata,
    "importlib.metadata._adapters" as importlib_metadata_adapters,
    "importlib.metadata._collections" as importlib_metadata_collections,
    "importlib.metadata._functools" as importlib_metadata_functools,
    "importlib.metadata._itertools" as importlib_metadata_itertools,
    "importlib.metadata._meta" as importlib_metadata_meta,
    "importlib.metadata._text" as importlib_metadata_text,
    importlib,
    _frozen_importlib,
    _frozen_importlib_external,
    // `weakref` (issues #3190, #3663): 100% native weak references (`ref`/
    // `ReferenceType`, `proxy`, `KeyedRef`, `WeakMethod`), `WeakSet`,
    // `WeakKeyDictionary`, `WeakValueDictionary` and `finalize`.
    weakref,
    // `unicodedata` (issues #3203, #3323): 100% native Rust Unicode 15.0.0
    // character database (`category`, `bidirectional`, `combining`,
    // `east_asian_width`, `mirrored`, `decomposition`, `decimal`, `digit`,
    // `numeric`, `name`, `lookup`, `normalize`, `is_normalized`,
    // `unidata_version`, native `UCD` class, `ucd_3_2_0`); no Python injection.
    unicodedata,
    // `codecs` (issues #3203, #3695): 100% native Rust Python 3.12 codec
    // registry, error handlers, BOM constants, incremental/stream/recoder
    // classes, and standard text + binary/text transform codecs.
    codecs,
    // `_multibytecodec` (issue #3912): `MultibyteIncrementalEncoder` /
    // `MultibyteIncrementalDecoder` / `MultibyteStreamReader` /
    // `MultibyteStreamWriter` (`Modules/cjkcodecs/multibytecodec.c`); the
    // driver lives in `codecs/cjk.rs`, the codecs in `pyrust_builtins::cjk`.
    _multibytecodec,
    // `_codecs_{cn,hk,iso2022,jp,kr,tw}` (issue #3912): `getcodec(name)` of
    // `Modules/cjkcodecs/_codecs_*.c`.
    _codecs_cn,
    _codecs_hk,
    _codecs_iso2022,
    _codecs_jp,
    _codecs_kr,
    _codecs_tw,
    // `token` (issues #3204, #3348): 100% native Rust token constants in
    // `token.rs`.  `tokenize` (issues #3204, #3479) is 100% native Rust in
    // `tokenize.rs` on top of the stateful PEP 701 lexer
    // (`tokenize/lexer.rs`); `ast` (issues #3204, #3648) is 100% native Rust in
    // `ast.rs` (+ `ast/`): full Python 3.12 AST parser, class hierarchy,
    // visitors, literal_eval, and unparser.
    token,
    tokenize,
    ast,
    // `ipaddress`, `_socket`, `socket`, and `selectors` (issues #3205, #3453,
    // #3611, #3629): Python 3.12 networking foundation modules — IPv4/IPv6
    // address/network/interface arithmetic in `ipaddress.rs` (+ `ipaddress/`),
    // the `std::net`-backed `_socket` (`Modules/socketmodule.c`) in
    // `_socket.rs`, `socket` (`Lib/socket.py`) in `socket.rs`, and `selectors`;
    // all four are 100% native Rust (no Python injection).
    ipaddress,
    _socket,
    // `sndhdr` (issue #3997): PEP 594 legacy sound header detection module
    // implemented natively in Rust.
    sndhdr,
    socket,
    selectors,
    // `socketserver` (issues #3223, #3595): Python 3.12 generic socket server
    // framework (`BaseServer`, `TCPServer`, `UDPServer`, `ThreadingMixIn`,
    // `ForkingMixIn`, `BaseRequestHandler`, `StreamRequestHandler`,
    // `DatagramRequestHandler`), 100% native Rust in `socketserver.rs`, no
    // Python injection.
    socketserver,
    // `copyreg`, `graphlib`, `threading`, and `queue` (issues #3208, #3459,
    // #3462, #3555, #3556): Python 3.12 pickle/copy extension registry and
    // topological graph sorter (`copyreg` and `graphlib` are 100% native Rust
    // in `copyreg.rs` / `graphlib.rs`, no Python injection), real OS-thread
    // synchronization primitives and threads (`threading` is 100% native Rust
    // in `threading.rs`, no Python injection), and synchronized queues (`queue` is 100% native Rust in
    // `queue.rs`, no Python injection).
    copyreg,
    graphlib,
    threading,
    queue,
    // `_queue` (issue #3556): `Empty` and `SimpleQueue`
    // (`Modules/_queuemodule.c`), 100% native Rust in `_queue.rs`.
    _queue,
    // `stat` (issues #3209, #3355) and `platform` (issues #3209, #3469) are 100%
    // native Rust in `stat.rs` / `platform.rs`, no Python injection;
    // `atexit` and `signal` (issues #3209, #3506): Python 3.12
    // OS/system utility stdlib modules; `signal` is 100% native Rust in
    // `signal.rs` (`Lib/signal.py`) over the native `_signal` (`_signal.rs`,
    // `Modules/signalmodule.c`), no Python injection.
    stat,
    platform,
    atexit,
    signal,
    _signal,
    // `http`, `http.client`, `http.server`, and `http.cookies` (issue #3207;
    // `http.cookies` is 100% native Rust in `http_cookies.rs`, issue #3478;
    // `http` itself is 100% native Rust in `http.rs`, issue #3507;
    // `http.client` is 100% native Rust in `http_client.rs`, issue #3612;
    // `http.server` is 100% native Rust in `http_server.rs`, issue #3626):
    // Python 3.12 HTTP enums (`HTTPStatus`, `HTTPMethod`), HTTP/1.1 client,
    // socket-backed HTTP server and static file handler, and RFC cookie
    // serialization/parsing.
    "http.client" as http_client,
    "http.server" as http_server,
    "http.cookies" as http_cookies,
    "http.cookiejar" as http_cookiejar,
    http,
    // `email` (`email.utils`, `email.header`, `email.policy`, `email.message`,
    // `email.parser`) and `mimetypes` (issues #3211, #3513; `mimetypes` is 100%
    // native Rust in `mimetypes.rs`, no Python injection), plus all remaining 19
    // native-Rust `email.*` submodules and `mailbox` (issue #3257).
    // `email.header` (issue #3618) is 100% native Rust in `email_header.rs`.
    // `email._policybase` and `email.policy` (issue #3619) are 100% native Rust
    // in `email_policybase.rs` and `email_policy.rs`.
    // `email.message` (issue #3620) is 100% native Rust in `email_message.rs`.
    // `email.parser` (issue #3621) is 100% native Rust in `email_parser.rs`.
    // `email` package root (issue #3622) is 100% native Rust in `email.rs`.
    // `email.utils` and `email._parseaddr` (issue #3610) are 100% native Rust
    // in `email_utils.rs` and `email_parseaddr.rs`.
    "email.errors" as email_errors,
    "email._encoded_words" as email_encoded_words,
    "email._header_value_parser" as email_header_value_parser,
    "email.base64mime" as email_base64mime,
    "email.quoprimime" as email_quoprimime,
    "email.encoders" as email_encoders,
    "email.charset" as email_charset,
    "email.iterators" as email_iterators,
    "email.feedparser" as email_feedparser,
    "email.generator" as email_generator,
    "email.contentmanager" as email_contentmanager,
    "email.headerregistry" as email_headerregistry,
    "email.mime" as email_mime,
    "email.mime.base" as email_mime_base,
    "email.mime.nonmultipart" as email_mime_nonmultipart,
    "email.mime.multipart" as email_mime_multipart,
    "email.mime.text" as email_mime_text,
    "email.mime.application" as email_mime_application,
    "email.mime.audio" as email_mime_audio,
    "email.mime.image" as email_mime_image,
    "email.mime.message" as email_mime_message,
    "email._parseaddr" as email_parseaddr,
    "email.utils" as email_utils,
    "email.header" as email_header,
    "email._policybase" as email_policybase,
    "email.policy" as email_policy,
    "email.message" as email_message,
    "email.parser" as email_parser,
    email,
    mailbox,
    // PEP 594 legacy module implemented 100% natively in Rust (#3996).
    mailcap,
    mimetypes,
    // `pyexpat`, `xml.parsers.expat`, `xml.sax.*`, `xml.dom.*`, and
    // `xml.etree.*` (issues #3210, #3260): 100% pure-Rust streaming XML/Expat
    // parser, SAX2 drivers/utilities, W3C DOM (minidom/pulldom/expatbuilder),
    // XInclude processor, and ElementTree.
    "pyexpat.errors" as pyexpat_errors,
    "pyexpat.model" as pyexpat_model,
    pyexpat,
    "xml.parsers.expat" as xml_parsers_expat,
    "xml.parsers" as xml_parsers,
    "xml.sax._exceptions" as xml_sax_exceptions,
    "xml.sax.handler" as xml_sax_handler,
    "xml.sax.xmlreader" as xml_sax_xmlreader,
    "xml.sax.saxutils" as xml_sax_saxutils,
    "xml.sax.expatreader" as xml_sax_expatreader,
    "xml.sax" as xml_sax,
    "xml.dom.minicompat" as xml_dom_minicompat,
    "xml.dom.domreg" as xml_dom_domreg,
    "xml.dom.NodeFilter" as xml_dom_nodefilter,
    "xml.dom.xmlbuilder" as xml_dom_xmlbuilder,
    "xml.dom.minidom" as xml_dom_minidom,
    "xml.dom.expatbuilder" as xml_dom_expatbuilder,
    "xml.dom.pulldom" as xml_dom_pulldom,
    "xml.dom" as xml_dom,
    "xml.etree.ElementPath" as xml_etree_elementpath,
    "xml.etree.ElementTree" as xml_etree_elementtree,
    "xml.etree.ElementInclude" as xml_etree_elementinclude,
    "xml.etree.cElementTree" as xml_etree_celementtree,
    "xml.etree" as xml_etree,
    xml,
    // `sqlite3` and `sqlite3.dbapi2` (issues #3225, #3647): 100% native-Rust
    // Python 3.12 DB-API 2.0 SQLite interface backed by bundled SQLite
    // (`rusqlite::ffi`).
    sqlite3,
    "sqlite3.dbapi2" as sqlite3_dbapi2,
    "sqlite3.__main__" as sqlite3_main,
    // `unittest.mock` (issues #3222, #3705): 100% native Rust port of
    // CPython 3.12.3's mocking/patching library (`Mock`, `MagicMock`,
    // `AsyncMock`, `PropertyMock`, `patch`, `create_autospec`, `mock_open`,
    // `seal`) in `unittest_mock.rs` (+ `unittest_mock/`), wired by its
    // `post_load_init` hook with no Python-source injection.
    "unittest.mock" as unittest_mock,
    // `doctest` (issues #3222, #3706): 100% native Rust port of CPython 3.12.3
    // `Lib/doctest.py` (`Example`, `DocTest`, `DocTestParser`, `DocTestFinder`,
    // `DocTestRunner`, `OutputChecker`, `DebugRunner`, `DocTestFailure`,
    // `UnexpectedException`, `TestResults`, `testmod`, `testfile`,
    // `run_docstring_examples`, `DocTestSuite`, `DocFileSuite`, `DocTestCase`,
    // `SkipDocTestCase`, `DocFileCase`, `script_from_examples`, `testsource`,
    // `debug*`) in `doctest.rs` (+ `doctest/`).
    doctest,
    // `timeit`, `opcode`, and `dis` (issue #3227): Python 3.12 benchmarking
    // (`Timer`, `timeit`, `repeat`, `main`; `timeit` is 100% native Rust in
    // `timeit.rs`, issue #3514, no Python injection), Python 3.12 bytecode opcode
    // metadata and `stack_effect`, and bytecode disassembly (`Instruction`,
    // `Positions`, `Bytecode`, `dis`, `distb`, `disassemble`,
    // `get_instructions`, `show_code`, `code_info`, `pretty_flags`,
    // `findlabels`, `findlinestarts`).  `dis` (issue #3546) is 100% native
    // Rust in `dis.rs` (+ `dis/`), wired by its `post_load_init` hook with no
    // Python-source injection; it disassembles PyRust's own register bytecode.
    timeit,
    opcode,
    dis,
    // `codeop`, `code`, and `rlcompleter` (issue #3228): Python 3.12
    // interactive interpreter and readline-completion stdlib modules.  `cmd`
    // (issues #3228, #3477), `codeop` (issue #3515), `code` (issue #3516) and
    // `rlcompleter` (issue #3598) are 100% native Rust in `cmd.rs`, `codeop.rs`,
    // `code.rs` and `rlcompleter.rs`.
    codeop,
    code,
    cmd,
    rlcompleter,
    // `zoneinfo` (PEP 615, issues #3226, #3628): 100% native Rust in
    // `zoneinfo.rs` (+ `zoneinfo/`) — full TZif v1/v2/v3/v4 binary parser,
    // POSIX TZ footer evaluator, PEP 495 fold/gap disambiguation, per-class
    // weak+strong cache, `TZPATH`/`reset_tzpath`/`available_timezones`;
    // `post_load_init` links `ZoneInfo` onto `datetime.tzinfo`.  No
    // Python-source injection.
    zoneinfo,
    "zoneinfo._common" as zoneinfo_common,
    "zoneinfo._tzpath" as zoneinfo_tzpath,
    "zoneinfo._zoneinfo" as zoneinfo_zoneinfo,
    // `locale` (issues #3226, #3539): 100% native Rust in `locale.rs`
    // (+ `locale/`) — CPython 3.12.3's number formatting APIs, the
    // `normalize` aliasing engine over `locale_alias` / `locale_encoding_alias`
    // / `windows_locale`, `getlocale`, `setlocale`, `getdefaultlocale` and
    // `getpreferredencoding`; `post_load_init` binds `from _locale import *`
    // and the module globals.  No Python-source injection.
    locale,
    // `_locale` (issue #3539): `setlocale`, `localeconv`, `strcoll`,
    // `strxfrm`, `getencoding`, `Error` and the `LC_*` constants
    // (`Modules/_localemodule.c`) over an emulated, per-interpreter C library
    // locale.
    _locale,
    // `gettext` (issues #3226, #3538): 100% native Rust in `gettext.rs`
    // (+ `gettext/`) — CPython 3.12.3's `NullTranslations`, `GNUTranslations`
    // (`.mo` reader), `c2py`, `find`, `translation`, `install` and the domain
    // API; `post_load_init` binds the module globals.  No Python-source
    // injection.
    gettext,
    // `linecache` (issues #3229, #3445): the whole CPython 3.12 source-line
    // cache implemented 100% natively in Rust (`linecache.rs`).
    linecache,
    // PEP 594 legacy module implemented 100% natively in Rust (#3996).
    pipes,
    // `pkgutil`, `runpy`, and `sysconfig` (issue #3229): Python 3.12 package
    // discovery/resolution utilities, module/script runner, and
    // build/install-scheme configuration interface.  `sysconfig` (issue #3521)
    // is 100% native Rust in `sysconfig.rs`; so is
    // `pkgutil` (issue #3596) in `pkgutil.rs` (+ `pkgutil/`) and `runpy` (issue
    // #3597) in `runpy.rs` (+ `runpy/`), whose
    // `post_load_init` binds the module globals.
    pkgutil,
    runpy,
    sysconfig,
    // `colorsys` (issues #3230, #3329) and `getopt` (issues #3230, #3330): 100%
    // native Rust in `colorsys.rs` / `getopt.rs`; no Python-source injection.
    // `fileinput` (issues #3230, #3485), `filecmp` (issues #3230, #3471),
    // `netrc` (issues #3230, #3451) and `quopri` (issues #3230, #3454) are 100%
    // native Rust in `fileinput.rs` / `filecmp.rs` / `netrc.rs` / `quopri.rs`.
    colorsys,
    fileinput,
    filecmp,
    netrc,
    // `nntplib` (issue #3999): 100% native-Rust Python 3.12.3 PEP 594 legacy
    // NNTP protocol module.
    nntplib,
    quopri,
    getopt,
    // `keyword`, `reprlib`, `sched`, `pickletools`, `optparse`, `this`, and
    // `antigravity` (issue #3248): 100% native-Rust Python 3.12 compact stdlib
    // modules built with PyRust's expanded macro toolkit.
    keyword,
    reprlib,
    sched,
    pickletools,
    optparse,
    this,
    antigravity,
    // `select`, `mmap`, `getpass`, and `webbrowser` (issue #3253): 100% native
    // Rust stdlib modules built with PyRust's expanded macro toolkit.
    select,
    mmap,
    getpass,
    webbrowser,
    // `_sitebuiltins` and `site` (issue #3243): 100% native-Rust CPython 3.12
    // site configuration, `.pth` processing, and interactive builtins.
    _sitebuiltins,
    site,
    // `bdb`, `pdb`, `_lsprof`, `cProfile`, `profile`, `pstats`, and `trace`
    // (issue #3247): 100% native-Rust Python 3.12 debugging, profiling, and
    // execution-tracing stdlib modules built on PyRust's live `sys.settrace` /
    // `sys.setprofile` hooks and expanded macro toolkit.
    bdb,
    pdb,
    _lsprof,
    "cProfile" as cprofile,
    profile,
    pstats,
    trace,
    // `gc`, `_tracemalloc`, `tracemalloc`, `faulthandler`, and `marshal`
    // (issue #3246): 100% native-Rust Python 3.12 runtime modules.
    gc,
    _tracemalloc,
    tracemalloc,
    faulthandler,
    marshal,
    // `stringprep`, `encodings` (+ `encodings.aliases`, `encodings.punycode`,
    // `encodings.idna`, and macro-generated standard codec submodules), and
    // native `_*` internal compatibility modules (issue #3250).
    stringprep,
    "encodings.aliases" as encodings_aliases,
    "encodings.punycode" as encodings_punycode,
    "encodings.idna" as encodings_idna,
    encodings,
    _imp,
    _compression,
    _compat_pickle,
    // `ssl` and `_ssl` (issue #3252): 100% native-Rust Python 3.12 TLS/SSL
    // modules backed by pure-Rust `rustls`.
    ssl,
    _ssl,
    _string,
    _strptime,
    // `pydoc_data`, `pydoc_data.topics`, and `pydoc` (issue #3255): 100%
    // native-Rust Python 3.12 documentation generator and help topic database
    // built with PyRust's expanded macro toolkit.
    "pydoc_data.topics" as pydoc_data_topics,
    pydoc_data,
    pydoc,
    // `logging.handlers`, `logging.config`, `json.{scanner,decoder,encoder,tool}`,
    // and `sqlite3.dump` (issue #3251): 100% native-Rust Python 3.12 stdlib
    // submodules built with PyRust's expanded macro toolkit.
    "logging.handlers" as logging_handlers,
    "logging.config" as logging_config,
    "json.scanner" as json_scanner,
    "json.decoder" as json_decoder,
    "json.encoder" as json_encoder,
    "json.tool" as json_tool,
    // `_pyrust_cli`: the private entry points of `python -m code` and
    // `python -m http.server`, whose CPython `__main__` blocks have no
    // `main()` to call (and whose modules' namespaces must stay CPython's).
    _pyrust_cli,
    "sqlite3.dump" as sqlite3_dump,
    // `_symtable`, `symtable`, `py_compile`, `compileall`, `zipimport`, `zipapp`,
    // `modulefinder`, `pyclbr`, and `tabnanny` (issue #3249): 100% native-Rust
    // Python 3.12 compiler, packaging, and source-analysis modules.
    _symtable,
    symtable,
    py_compile,
    compileall,
    zipimport,
    zipapp,
    modulefinder,
    pyclbr,
    tabnanny,
    // `wsgiref` (`.util`, `.headers`, `.handlers`, `.simple_server`,
    // `.validate`, `.types`) and `xmlrpc` (`.client`, `.server`) (issue #3256):
    // 100% native-Rust Python 3.12 web & RPC stdlib modules built with PyRust's
    // expanded macro toolkit.
    "wsgiref.util" as wsgiref_util,
    "wsgiref.headers" as wsgiref_headers,
    "wsgiref.handlers" as wsgiref_handlers,
    "wsgiref.simple_server" as wsgiref_simple_server,
    "wsgiref.validate" as wsgiref_validate,
    "wsgiref.types" as wsgiref_types,
    wsgiref,
    // PEP 594 legacy module implemented 100% natively in Rust (#3996).
    xdrlib,
    "xmlrpc.client" as xmlrpc_client,
    "xmlrpc.server" as xmlrpc_server,
    xmlrpc,
    // `dbm`, `dbm.dumb`, `shelve`, `plistlib`, and `wave` (issue #3259): 100%
    // native-Rust Python 3.12 persistence and binary format stdlib modules
    // built with PyRust's expanded macro toolkit.
    "dbm.dumb" as dbm_dumb,
    #[cfg(unix)]
    _gdbm,
    #[cfg(unix)]
    "dbm.gnu" as dbm_gnu,
    #[cfg(unix)]
    _dbm,
    #[cfg(unix)]
    "dbm.ndbm" as dbm_ndbm,
    dbm,
    shelve,
    plistlib,
    wave,
    // POSIX OS modules (issues #3261, #3982): 100% native-Rust Unix-only Python 3.12
    // stdlib modules gated with `#[cfg(unix)]` (raising `ModuleNotFoundError`
    // on Windows matching CPython 3.12).
    #[cfg(unix)]
    _posixsubprocess,
    #[cfg(unix)]
    _posixshmem,
    #[cfg(unix)]
    posix,
    #[cfg(unix)]
    fcntl,
    #[cfg(unix)]
    termios,
    #[cfg(unix)]
    tty,
    #[cfg(unix)]
    pty,
    #[cfg(unix)]
    pwd,
    #[cfg(unix)]
    grp,
    #[cfg(unix)]
    resource,
    #[cfg(unix)]
    syslog,
    // PEP 594 legacy Unix stdlib modules implemented natively in Rust (#4000).
    #[cfg(unix)]
    _crypt,
    crypt,
    #[cfg(unix)]
    nis,
    #[cfg(unix)]
    ossaudiodev,
    #[cfg(unix)]
    spwd,
    // `ftplib`, `smtplib`, `poplib`, and `imaplib` (issue #3258): 100% native-Rust
    // Python 3.12 internet protocol client modules built over `socket` and `ssl`
    // using PyRust's expanded macro toolkit.
    ftplib,
    smtplib,
    poplib,
    imaplib,
    // Windows-only OS modules (issue #3262): 100% native-Rust Python 3.12
    // modules gated with `#[cfg(windows)]` so Unix raises `ModuleNotFoundError`.
    #[cfg(windows)]
    nt,
    #[cfg(windows)]
    msvcrt,
    #[cfg(windows)]
    winreg,
    #[cfg(windows)]
    winsound,
    // `_winapi` and `_overlapped` (issue #3898): the Win32 handle, pipe,
    // process and overlapped-I/O primitives behind `asyncio`'s Windows loops.
    #[cfg(windows)]
    _winapi,
    #[cfg(windows)]
    _overlapped,
    // `_wmi` (issue #4053): CPython 3.12.3's `PC/_wmimodule.cpp` WMI query
    // helper (`exec_query`), over raw COM vtables.
    #[cfg(windows)]
    _wmi,
    // `_ctypes`, `ctypes`, `ctypes._aix`, `ctypes._endian`, `ctypes.macholib.*`,
    // `ctypes.util`, and `ctypes.wintypes`
    // (issues #3265, #3983): 100% native-Rust Python 3.12 FFI with zero C libffi dependency.
    _ctypes,
    "ctypes._aix" as ctypes_aix,
    "ctypes._endian" as ctypes_endian,
    "ctypes.macholib.dylib" as ctypes_macholib_dylib,
    "ctypes.macholib.framework" as ctypes_macholib_framework,
    "ctypes.macholib.dyld" as ctypes_macholib_dyld,
    "ctypes.macholib" as ctypes_macholib,
    "ctypes.util" as ctypes_util,
    "ctypes.wintypes" as ctypes_wintypes,
    ctypes,
    // Cross-platform macOS and AIX build/linker helpers (issue #3983).
    _osx_support,
    _aix_support,
    // `concurrent` and `concurrent.futures` (`.{_base,thread,process}`)
    // (issue #3263): 100% native-Rust Python 3.12 thread-pool and process-pool
    // executors and futures built with PyRust's expanded macro toolkit.
    "concurrent.futures._base" as concurrent_futures_base,
    "concurrent.futures.thread" as concurrent_futures_thread,
    "concurrent.futures.process" as concurrent_futures_process,
    "concurrent.futures" as concurrent_futures,
    concurrent,
    // `venv` and `ensurepip` (issue #3267): 100% native-Rust Python 3.12
    // virtual environment creation and pip bootstrapping modules.
    venv,
    "ensurepip.__main__" as ensurepip_main,
    "ensurepip._uninstall" as ensurepip_uninstall,
    ensurepip,
    // `readline` and `curses` ecosystem (issue #3266): 100% native-Rust
    // Unix-only Python 3.12 stdlib modules (zero `libncurses` C linkage).
    #[cfg(unix)]
    readline,
    #[cfg(unix)]
    _curses,
    #[cfg(unix)]
    _curses_panel,
    #[cfg(unix)]
    curses,
    #[cfg(unix)]
    "curses.ascii" as curses_ascii,
    #[cfg(unix)]
    "curses.has_key" as curses_has_key,
    #[cfg(unix)]
    "curses.panel" as curses_panel,
    #[cfg(unix)]
    "curses.textpad" as curses_textpad,
    // `_multiprocessing` and `multiprocessing` package (issue #3264): 100%
    // native-Rust Python 3.12 process spawning/forking, IPC, queues, locks,
    // shared memory, managers, pools, and `multiprocessing.dummy`.
    _multiprocessing,
    "multiprocessing.util" as multiprocessing_util,
    "multiprocessing.process" as multiprocessing_process,
    "multiprocessing.connection" as multiprocessing_connection,
    "multiprocessing.queues" as multiprocessing_queues,
    "multiprocessing.synchronize" as multiprocessing_synchronize,
    "multiprocessing.spawn" as multiprocessing_spawn,
    "multiprocessing.context" as multiprocessing_context,
    "multiprocessing.shared_memory" as multiprocessing_shared_memory,
    "multiprocessing.sharedctypes" as multiprocessing_sharedctypes,
    "multiprocessing.heap" as multiprocessing_heap,
    "multiprocessing.reduction" as multiprocessing_reduction,
    "multiprocessing.resource_tracker" as multiprocessing_resource_tracker,
    "multiprocessing.resource_sharer" as multiprocessing_resource_sharer,
    "multiprocessing.managers" as multiprocessing_managers,
    "multiprocessing.pool" as multiprocessing_pool,
    "multiprocessing.dummy.connection" as multiprocessing_dummy_connection,
    "multiprocessing.dummy" as multiprocessing_dummy,
    #[cfg(windows)]
    "multiprocessing.popen_spawn_win32" as multiprocessing_popen_spawn_win32,
    #[cfg(unix)]
    "multiprocessing.popen_spawn_posix" as multiprocessing_popen_spawn_posix,
    #[cfg(unix)]
    "multiprocessing.popen_fork" as multiprocessing_popen_fork,
    #[cfg(unix)]
    "multiprocessing.popen_forkserver" as multiprocessing_popen_forkserver,
    "multiprocessing.forkserver" as multiprocessing_forkserver,
    multiprocessing,
    "asyncio.sslproto" as asyncio_sslproto,
    // Pure-Python reference modules implemented natively in Rust (#3974).
    _py_abc,
    _pylong,
    // PEP 594 legacy stdlib modules implemented natively in Rust (#3995).
    cgi,
    cgitb,
    // PEP 594 legacy audio modules implemented natively in Rust (#3998).
    audioop,
    aifc,
    sunau,
    // PEP 594 legacy Windows MSI modules implemented natively in Rust (#4001).
    #[cfg(windows)]
    _msi,
    #[cfg(windows)]
    "msilib.schema" as msilib_schema,
    #[cfg(windows)]
    "msilib.sequence" as msilib_sequence,
    #[cfg(windows)]
    "msilib.text" as msilib_text,
    #[cfg(windows)]
    msilib,
}

pub(crate) use concurrent_futures_base as bodies_helpers_cf_base;

/// Registrations available before any import: the `builtins` families.
///
/// This is the registry's first tier.  It is merged into one sorted table at
/// compile time, so resolving `len` or `list.__getitem__` never reads another
/// module's registrations.
pub(crate) const TIER1_REG_FAMILIES: &[&[BuiltinReg]] = builtins::REG_FAMILIES;

/// First-tier registrations that belong to no module: the shared
/// `_structseq` hooks, reachable as soon as `sys` builds a struct sequence.
pub(crate) const TIER1_EXTRA_REGS: &[BuiltinReg] = macros::STRUCTSEQ_REGS;

/// Every module table that feeds the registry's lazy tier.  Each row names a
/// module and points at its `REGS` slice; nothing here reads a slice.
pub(crate) const MODULE_REG_TABLES: &[&[ModuleRegs]] = &[
    MODULE_REGS,
    asyncio_submodules::MODULE_REGS,
    encodings_codecs::MODULE_REGS,
    encodings_codecs::CJK_MODULE_REGS,
    encodings_codecs::EXTRA_MODULE_REGS,
    internal_shims::MODULE_REGS,
    #[cfg(test)]
    macro_tests::MODULE_REGS,
];

/// Every registration of every module, in declaration order.
///
/// Test-only: production code never materialises this list.  The registry's
/// tests use it to check that names are globally unique and that each one
/// resolves through the lazy lookup.
#[cfg(test)]
pub(crate) fn all_regs() -> Vec<BuiltinReg> {
    let mut all: Vec<BuiltinReg> = Vec::new();
    for family in TIER1_REG_FAMILIES {
        all.extend_from_slice(family);
    }
    all.extend_from_slice(TIER1_EXTRA_REGS);
    for table in MODULE_REG_TABLES {
        for module in *table {
            all.extend_from_slice(module.regs);
        }
    }
    all
}

include!("finalization.rs");

#[cfg(test)]
thread_local! {
    static BUILTIN_LOAD_COUNTS: std::cell::RefCell<std::collections::HashMap<&'static str, usize>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(test)]
fn record_builtin_module_load(name: &'static str) {
    BUILTIN_LOAD_COUNTS.with(|counts| {
        *counts.borrow_mut().entry(name).or_insert(0) += 1;
    });
}

#[cfg(test)]
fn reset_builtin_load_counts() {
    BUILTIN_LOAD_COUNTS.with(|counts| counts.borrow_mut().clear());
}

#[cfg(test)]
fn builtin_load_count(name: &str) -> usize {
    BUILTIN_LOAD_COUNTS.with(|counts| counts.borrow().get(name).copied().unwrap_or(0))
}

#[cfg(test)]
mod injection_guard_tests;
#[cfg(test)]
mod macro_tests;

#[cfg(test)]
mod lazy_facade_tests {
    use super::*;
    use crate::interpreter::Interpreter;

    #[test]
    fn modules_rs_has_zero_load_builtin_module_existence_probes() {
        let src = include_str!("../interpreter/runtime/namespaces/modules.rs");
        for (idx, line) in src.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            assert!(
                !(line.contains("load_builtin_module(")
                    && (line.contains(".is_some()") || line.contains(".is_none()"))),
                "modules.rs:{} uses allocating load_builtin_module(...).is_some()/is_none() probe; \
                 use is_builtin_module(...) instead: {line}",
                idx + 1
            );
        }
    }

    #[test]
    fn package_facades_have_zero_eager_super_module_calls() {
        let bodies_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/builtin_modules/bodies");
        for entry in std::fs::read_dir(&bodies_dir).expect("read builtin_modules/bodies") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).expect("read facade body");
            for (idx, line) in src.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                let has_eager_submod = line
                    .split("super::")
                    .skip(1)
                    .any(|rest| rest.contains("::module()"));
                assert!(
                    !has_eager_submod,
                    "{}:{} eagerly constructs a submodule via super::*::module(); \
                     load submodules lazily or via interp.load_module(...) in post_load_init: {line}",
                    path.display(),
                    idx + 1
                );
            }
        }
    }

    #[test]
    fn startup_constructs_os_and_os_path_at_most_once() {
        reset_builtin_load_counts();
        let mut interp = Interpreter::default();
        interp.load_module("site").expect("startup import site");
        let platform_path = if cfg!(windows) { "ntpath" } else { "posixpath" };
        assert_eq!(
            builtin_load_count("os"),
            1,
            "os must construct at most once at startup"
        );
        assert_eq!(
            builtin_load_count(platform_path),
            1,
            "{platform_path} (aliased as os.path) must construct at most once at startup"
        );
    }

    #[test]
    fn eager_cpython_submodules_construct_exactly_once() {
        reset_builtin_load_counts();
        let mut interp = Interpreter::default();
        let platform_path = if cfg!(windows) { "ntpath" } else { "posixpath" };
        interp.load_module("os").expect("import os");
        interp.load_module("os.path").expect("import os.path");
        assert_eq!(builtin_load_count("os"), 1);
        assert_eq!(builtin_load_count(platform_path), 1);

        interp.load_module("encodings").expect("import encodings");
        interp
            .load_module("encodings.aliases")
            .expect("import encodings.aliases");
        assert_eq!(builtin_load_count("encodings"), 1);
        assert_eq!(builtin_load_count("encodings.aliases"), 1);

        interp.load_module("pyexpat").expect("import pyexpat");
        interp
            .load_module("pyexpat.errors")
            .expect("import pyexpat.errors");
        interp
            .load_module("pyexpat.model")
            .expect("import pyexpat.model");
        assert_eq!(builtin_load_count("pyexpat"), 1);
        assert_eq!(builtin_load_count("pyexpat.errors"), 1);
        assert_eq!(builtin_load_count("pyexpat.model"), 1);
    }
}
