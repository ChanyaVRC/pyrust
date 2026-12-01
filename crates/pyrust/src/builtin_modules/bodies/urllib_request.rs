// `urllib.request` module — 100% native Rust port of CPython 3.12.3's
// `Lib/urllib/request.py` (issues #3223, #3627); no Python source is injected.
//
// Layout of `bodies/urllib_request/`:
// - `support.rs`        — `gil_local!` per-interpreter state & Python helpers
// - `request_opener.rs` — `urlopen`, `install_opener`, `urlretrieve`,
//                         `urlcleanup`, `request_host`, `build_opener`,
//                         `Request`, `OpenerDirector`, `BaseHandler`
// - `handlers.rs`       — `HTTPErrorProcessor`, `HTTPDefaultErrorHandler`,
//                         `HTTPRedirectHandler`, `_parse_proxy`, `ProxyHandler`,
//                         `AbstractHTTPHandler`, `HTTPHandler`, `HTTPSHandler`,
//                         `HTTPCookieProcessor`, `UnknownHandler`, `FileHandler`,
//                         `FTPHandler`, `CacheFTPHandler`, `ftpwrapper`,
//                         `DataHandler`
// - `auth.rs`           — `HTTPPasswordMgr*`, `AbstractBasicAuthHandler`,
//                         `HTTPBasicAuthHandler`, `ProxyBasicAuthHandler`,
//                         `AbstractDigestAuthHandler`, `HTTPDigestAuthHandler`,
//                         `ProxyDigestAuthHandler`, `parse_keqv_list`,
//                         `parse_http_list`
// - `legacy.rs`         — `URLopener`, `FancyURLopener`, `localhost`,
//                         `thishost`, `ftperrors`, `noheaders`,
//                         `pathname2url`/`url2pathname`, proxy discovery & bypass
// - `docs.rs`           — CPython 3.12.3 docstrings
//
// Reference: <https://docs.python.org/3.12/library/urllib.request.html>

#[path = "urllib_request/auth.rs"]
mod auth;
#[path = "urllib_request/docs.rs"]
mod docs;
#[path = "urllib_request/handlers.rs"]
mod handlers;
#[path = "urllib_request/legacy.rs"]
mod legacy;
#[path = "urllib_request/request_opener.rs"]
mod request_opener;
#[path = "urllib_request/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyModule, Value, ValueKind};

const ALL_BASE: [&str; 33] = [
    // Classes
    "Request",
    "OpenerDirector",
    "BaseHandler",
    "HTTPDefaultErrorHandler",
    "HTTPRedirectHandler",
    "HTTPCookieProcessor",
    "ProxyHandler",
    "HTTPPasswordMgr",
    "HTTPPasswordMgrWithDefaultRealm",
    "HTTPPasswordMgrWithPriorAuth",
    "AbstractBasicAuthHandler",
    "HTTPBasicAuthHandler",
    "ProxyBasicAuthHandler",
    "AbstractDigestAuthHandler",
    "HTTPDigestAuthHandler",
    "ProxyDigestAuthHandler",
    "HTTPHandler",
    "FileHandler",
    "FTPHandler",
    "CacheFTPHandler",
    "DataHandler",
    "UnknownHandler",
    "HTTPErrorProcessor",
    // Functions
    "urlopen",
    "install_opener",
    "build_opener",
    "pathname2url",
    "url2pathname",
    "getproxies",
    // Legacy interface
    "urlretrieve",
    "urlcleanup",
    "URLopener",
    "FancyURLopener",
];

const MODULE_ORDER: [&str; 87] = [
    "base64",
    "bisect",
    "email",
    "hashlib",
    "http",
    "io",
    "os",
    "re",
    "socket",
    "string",
    "sys",
    "time",
    "tempfile",
    "contextlib",
    "warnings",
    "URLError",
    "HTTPError",
    "ContentTooShortError",
    "urlparse",
    "urlsplit",
    "urljoin",
    "unwrap",
    "quote",
    "unquote",
    "_splittype",
    "_splithost",
    "_splitport",
    "_splituser",
    "_splitpasswd",
    "_splitattr",
    "_splitquery",
    "_splitvalue",
    "_splittag",
    "_to_bytes",
    "unquote_to_bytes",
    "urlunparse",
    "addinfourl",
    "addclosehook",
    "ssl",
    "_have_ssl",
    "__all__",
    "__version__",
    "_opener",
    "urlopen",
    "install_opener",
    "_url_tempfiles",
    "urlretrieve",
    "urlcleanup",
    "_cut_port_re",
    "request_host",
    "Request",
    "OpenerDirector",
    "build_opener",
    "BaseHandler",
    "HTTPErrorProcessor",
    "HTTPDefaultErrorHandler",
    "HTTPRedirectHandler",
    "_parse_proxy",
    "ProxyHandler",
    "HTTPPasswordMgr",
    "HTTPPasswordMgrWithDefaultRealm",
    "HTTPPasswordMgrWithPriorAuth",
    "AbstractBasicAuthHandler",
    "HTTPBasicAuthHandler",
    "ProxyBasicAuthHandler",
    "_randombytes",
    "AbstractDigestAuthHandler",
    "HTTPDigestAuthHandler",
    "ProxyDigestAuthHandler",
    "AbstractHTTPHandler",
    "HTTPHandler",
    "HTTPSHandler",
    "HTTPCookieProcessor",
    "UnknownHandler",
    "parse_keqv_list",
    "parse_http_list",
    "FileHandler",
    "_safe_gethostbyname",
    "FTPHandler",
    "CacheFTPHandler",
    "DataHandler",
    "MAXFTPCACHE",
    "url2pathname",
    "pathname2url",
    "ftpcache",
    "URLopener",
    "FancyURLopener",
];

// ── Private native state structs for internal callable/iterator helpers ──────

struct ProxyOpenState {
    proxy: Value,
    proxy_type: Value,
    meth: Value,
}

struct RealmIterState {
    matches_iter: Value,
    header: Value,
    found_challenge: bool,
    exhausted: bool,
}

struct DigestHashState {
    algo: String,
}

struct DigestKdState {
    h_fn: Value,
}

/// The docstring of a native `urllib.request` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn class_rc(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "urllib.request: missing class {name}"
        ))),
    }
}

fn take_hidden_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow_mut()
        .attrs
        .shift_remove(name)
        .ok_or_else(|| PyError::runtime(format!("urllib.request: missing helper class {name}")))
}

fn install_property(
    interp: &mut Interpreter,
    class: &Rc<RefCell<PyClass>>,
    prop_name: &str,
    get_key: &str,
    set_key: &str,
    del_key: &str,
) -> Result<()> {
    let (fget, fset, fdel) = {
        let mut cls = class.borrow_mut();
        let fget = cls
            .attrs
            .shift_remove(get_key)
            .ok_or_else(|| PyError::runtime(format!("urllib.request: missing {get_key}")))?;
        let fset = cls
            .attrs
            .shift_remove(set_key)
            .ok_or_else(|| PyError::runtime(format!("urllib.request: missing {set_key}")))?;
        let fdel = cls
            .attrs
            .shift_remove(del_key)
            .ok_or_else(|| PyError::runtime(format!("urllib.request: missing {del_key}")))?;
        (fget, fset, fdel)
    };
    let prop = pyrust_builtins::property::property(fget, fset, fdel);
    if let Ok(set_name) = interp.get_attr(&prop, "__set_name__") {
        let _ = support::call(
            interp,
            set_name,
            &[Value::py_class(Rc::clone(class)), Value::string(prop_name)],
        );
    }
    let mut cls = class.borrow_mut();
    cls.attrs.insert(prop_name.to_string(), prop);
    cls.bump_mutation_version();
    Ok(())
}

fn alias_class_attr(
    src_class: &Rc<RefCell<PyClass>>,
    src_name: &str,
    dst_class: &Rc<RefCell<PyClass>>,
    dst_names: &[&str],
) -> Result<()> {
    let val = src_class
        .borrow()
        .attrs
        .get(src_name)
        .cloned()
        .ok_or_else(|| PyError::runtime(format!("urllib.request: missing attr {src_name}")))?;
    let mut dst = dst_class.borrow_mut();
    for &name in dst_names {
        dst.attrs.insert(name.to_string(), val.clone());
    }
    dst.bump_mutation_version();
    Ok(())
}

/// Bind `Lib/urllib/request.py`'s imports, class bases, properties, aliases,
/// and per-interpreter `gil_local!` state.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Imports matching CPython 3.12.3
    let base64 = interp.load_module("base64")?;
    let bisect = interp.load_module("bisect")?;
    let email = interp.load_module("email")?;
    let hashlib = interp.load_module("hashlib")?;
    let http_client = interp.load_module("http.client")?;
    let http = interp.load_module("http")?;
    let io = interp.load_module("io")?;
    let os = interp.load_module("os")?;
    let re = interp.load_module("re")?;
    let socket = interp.load_module("socket")?;
    let string = interp.load_module("string")?;
    let sys = interp.load_module("sys")?;
    let time = interp.load_module("time")?;
    let tempfile = interp.load_module("tempfile")?;
    let contextlib = interp.load_module("contextlib")?;
    let warnings = interp.load_module("warnings")?;
    let urllib_error = interp.load_module("urllib.error")?;
    let urllib_parse = interp.load_module("urllib.parse")?;
    let urllib_response = interp.load_module("urllib.response")?;

    let ssl_opt = interp.load_module("ssl").ok();
    let have_ssl = ssl_opt.is_some();

    let default_timeout = interp.get_attr(&socket, "_GLOBAL_DEFAULT_TIMEOUT")?;

    // Compute __version__ = '%d.%d' % sys.version_info[:2]
    let ver_info = interp.get_attr(&sys, "version_info")?;
    let major = support::getitem(interp, &ver_info, Value::int(0))?;
    let minor = support::getitem(interp, &ver_info, Value::int(1))?;
    let version = support::percent_str(interp, "%d.%d", Value::tuple(vec![major, minor]))?;
    let urlopener_version = support::percent_str(interp, "Python-urllib/%s", version.clone())?;

    // Extract private native helper classes (removed from public namespace)
    let proxy_open_cls = take_hidden_class(module, "_ProxyOpenCallable")?;
    let realm_iter_cls = take_hidden_class(module, "_RealmIterator")?;
    let digest_hash_cls = take_hidden_class(module, "_DigestHashCallable")?;
    let digest_kd_cls = take_hidden_class(module, "_DigestKdCallable")?;

    let url_tempfiles = Value::list(Vec::new());

    // Install per-interpreter gil_local! state
    support::install(support::State {
        module: Rc::clone(module),
        default_timeout,
        opener: None,
        url_tempfiles: url_tempfiles.clone(),
        localhost: None,
        thishost: None,
        ftperrors: None,
        noheaders: None,
        proxy_open_cls,
        realm_iter_cls,
        digest_hash_cls,
        digest_kd_cls,
    });

    // Compile regexes via Python `re.compile`
    let re_compile = interp.get_attr(&re, "compile")?;
    let re_ascii = interp.get_attr(&re, "ASCII")?;
    let re_i = interp.get_attr(&re, "I")?;
    let cut_port_re = support::call(
        interp,
        re_compile.clone(),
        &[Value::string(r":\d+$"), re_ascii],
    )?;
    let basic_auth_rx = support::call(
        interp,
        re_compile,
        &[
            Value::string(r#"(?:^|,)[ \t]*([^ \t,]+)[ \t]+realm=(["']?)([^"']*)\2"#),
            re_i,
        ],
    )?;

    // Build __all__
    let has_https_conn = support::hasattr(interp, &http_client, "HTTPSConnection")?;
    let mut all_items: Vec<Value> = ALL_BASE.iter().map(|s| Value::string(*s)).collect();
    if has_https_conn {
        all_items.push(Value::string("HTTPSHandler"));
    }

    // Wire class hierarchy & attributes
    let req_cls = class_rc(module, "Request")?;
    install_property(
        interp,
        &req_cls,
        "full_url",
        "_get_full_url",
        "_set_full_url",
        "_del_full_url",
    )?;
    install_property(
        interp,
        &req_cls,
        "data",
        "_get_data",
        "_set_data",
        "_del_data",
    )?;

    let base_handler = class_rc(module, "BaseHandler")?;
    let http_error_processor = class_rc(module, "HTTPErrorProcessor")?;
    let http_default_error = class_rc(module, "HTTPDefaultErrorHandler")?;
    let http_redirect = class_rc(module, "HTTPRedirectHandler")?;
    let proxy_handler = class_rc(module, "ProxyHandler")?;
    let pwd_mgr = class_rc(module, "HTTPPasswordMgr")?;
    let pwd_mgr_default = class_rc(module, "HTTPPasswordMgrWithDefaultRealm")?;
    let pwd_mgr_prior = class_rc(module, "HTTPPasswordMgrWithPriorAuth")?;
    let abs_basic = class_rc(module, "AbstractBasicAuthHandler")?;
    let http_basic = class_rc(module, "HTTPBasicAuthHandler")?;
    let proxy_basic = class_rc(module, "ProxyBasicAuthHandler")?;
    let abs_digest = class_rc(module, "AbstractDigestAuthHandler")?;
    let http_digest = class_rc(module, "HTTPDigestAuthHandler")?;
    let proxy_digest = class_rc(module, "ProxyDigestAuthHandler")?;
    let abs_http = class_rc(module, "AbstractHTTPHandler")?;
    let http_handler = class_rc(module, "HTTPHandler")?;
    let https_handler = class_rc(module, "HTTPSHandler")?;
    let cookie_proc = class_rc(module, "HTTPCookieProcessor")?;
    let unknown_handler = class_rc(module, "UnknownHandler")?;
    let file_handler = class_rc(module, "FileHandler")?;
    let ftp_handler = class_rc(module, "FTPHandler")?;
    let cache_ftp = class_rc(module, "CacheFTPHandler")?;
    let data_handler = class_rc(module, "DataHandler")?;
    let urlopener = class_rc(module, "URLopener")?;
    let fancy_urlopener = class_rc(module, "FancyURLopener")?;

    link_class_bases(&http_error_processor, vec![Rc::clone(&base_handler)]);
    link_class_bases(&http_default_error, vec![Rc::clone(&base_handler)]);
    link_class_bases(&http_redirect, vec![Rc::clone(&base_handler)]);
    link_class_bases(&proxy_handler, vec![Rc::clone(&base_handler)]);
    link_class_bases(&pwd_mgr_default, vec![Rc::clone(&pwd_mgr)]);
    link_class_bases(&pwd_mgr_prior, vec![Rc::clone(&pwd_mgr_default)]);
    link_class_bases(
        &http_basic,
        vec![Rc::clone(&abs_basic), Rc::clone(&base_handler)],
    );
    link_class_bases(
        &proxy_basic,
        vec![Rc::clone(&abs_basic), Rc::clone(&base_handler)],
    );
    link_class_bases(
        &http_digest,
        vec![Rc::clone(&base_handler), Rc::clone(&abs_digest)],
    );
    link_class_bases(
        &proxy_digest,
        vec![Rc::clone(&base_handler), Rc::clone(&abs_digest)],
    );
    link_class_bases(&abs_http, vec![Rc::clone(&base_handler)]);
    link_class_bases(&http_handler, vec![Rc::clone(&abs_http)]);
    link_class_bases(&https_handler, vec![Rc::clone(&abs_http)]);
    link_class_bases(&cookie_proc, vec![Rc::clone(&base_handler)]);
    link_class_bases(&unknown_handler, vec![Rc::clone(&base_handler)]);
    link_class_bases(&file_handler, vec![Rc::clone(&base_handler)]);
    link_class_bases(&ftp_handler, vec![Rc::clone(&base_handler)]);
    link_class_bases(&cache_ftp, vec![Rc::clone(&ftp_handler)]);
    link_class_bases(&data_handler, vec![Rc::clone(&base_handler)]);
    link_class_bases(&fancy_urlopener, vec![Rc::clone(&urlopener)]);

    // Method aliases and runtime class attributes
    alias_class_attr(
        &http_error_processor,
        "http_response",
        &http_error_processor,
        &["https_response"],
    )?;
    alias_class_attr(
        &http_redirect,
        "http_error_302",
        &http_redirect,
        &[
            "http_error_301",
            "http_error_303",
            "http_error_307",
            "http_error_308",
        ],
    )?;
    {
        let mut cls = abs_basic.borrow_mut();
        cls.attrs.insert("rx".to_string(), basic_auth_rx);
        cls.bump_mutation_version();
    }
    alias_class_attr(&abs_basic, "http_request", &abs_basic, &["https_request"])?;
    alias_class_attr(&abs_basic, "http_response", &abs_basic, &["https_response"])?;
    alias_class_attr(&abs_http, "do_request_", &http_handler, &["http_request"])?;
    alias_class_attr(&abs_http, "do_request_", &https_handler, &["https_request"])?;
    alias_class_attr(
        &cookie_proc,
        "http_request",
        &cookie_proc,
        &["https_request"],
    )?;
    alias_class_attr(
        &cookie_proc,
        "http_response",
        &cookie_proc,
        &["https_response"],
    )?;
    {
        let mut cls = urlopener.borrow_mut();
        cls.attrs.insert("version".to_string(), urlopener_version);
        if !have_ssl {
            cls.attrs.shift_remove("_https_connection");
            cls.attrs.shift_remove("open_https");
        }
        cls.bump_mutation_version();
    }

    // Platform-specific pathname2url/url2pathname & proxy aliases
    #[cfg(windows)]
    let (url2pathname_val, pathname2url_val) = {
        let nturl2path = interp.load_module("nturl2path")?;
        (
            interp.get_attr(&nturl2path, "url2pathname")?,
            interp.get_attr(&nturl2path, "pathname2url")?,
        )
    };

    let randombytes = interp.get_attr(&os, "urandom")?;

    // Collect `from urllib.{error,parse,response} import ...` bindings
    let mut imported_attrs: Vec<(&str, Value)> = Vec::new();
    for name in ["URLError", "HTTPError", "ContentTooShortError"] {
        imported_attrs.push((name, interp.get_attr(&urllib_error, name)?));
    }
    for name in [
        "urlparse",
        "urlsplit",
        "urljoin",
        "unwrap",
        "quote",
        "unquote",
        "_splittype",
        "_splithost",
        "_splitport",
        "_splituser",
        "_splitpasswd",
        "_splitattr",
        "_splitquery",
        "_splitvalue",
        "_splittag",
        "_to_bytes",
        "unquote_to_bytes",
        "urlunparse",
    ] {
        imported_attrs.push((name, interp.get_attr(&urllib_parse, name)?));
    }
    for name in ["addinfourl", "addclosehook"] {
        imported_attrs.push((name, interp.get_attr(&urllib_response, name)?));
    }

    // Populate module namespace
    {
        let mut m = module.borrow_mut();
        m.insert_attr("base64".to_string(), base64);
        m.insert_attr("bisect".to_string(), bisect);
        m.insert_attr("email".to_string(), email);
        m.insert_attr("hashlib".to_string(), hashlib);
        m.insert_attr("http".to_string(), http);
        m.insert_attr("io".to_string(), io);
        m.insert_attr("os".to_string(), os);
        m.insert_attr("re".to_string(), re);
        m.insert_attr("socket".to_string(), socket);
        m.insert_attr("string".to_string(), string);
        m.insert_attr("sys".to_string(), sys);
        m.insert_attr("time".to_string(), time);
        m.insert_attr("tempfile".to_string(), tempfile);
        m.insert_attr("contextlib".to_string(), contextlib);
        m.insert_attr("warnings".to_string(), warnings);

        for (name, val) in imported_attrs {
            m.insert_attr(name.to_string(), val);
        }

        if let Some(ssl_mod) = ssl_opt {
            m.insert_attr("ssl".to_string(), ssl_mod);
        }
        m.insert_attr("_have_ssl".to_string(), Value::bool_(have_ssl));
        m.insert_attr("__all__".to_string(), Value::list(all_items));
        m.insert_attr("__version__".to_string(), version);
        m.insert_attr("_opener".to_string(), Value::none());
        m.insert_attr("_url_tempfiles".to_string(), url_tempfiles);
        m.insert_attr("_cut_port_re".to_string(), cut_port_re);
        m.insert_attr("_randombytes".to_string(), randombytes);
        m.insert_attr("MAXFTPCACHE".to_string(), Value::int(10));
        m.insert_attr("ftpcache".to_string(), Value::dict(PyDict::default()));
        m.insert_attr("_localhost".to_string(), Value::none());
        m.insert_attr("_thishost".to_string(), Value::none());
        m.insert_attr("_ftperrors".to_string(), Value::none());
        m.insert_attr("_noheaders".to_string(), Value::none());

        if !has_https_conn {
            m.attrs.shift_remove("HTTPSHandler");
        }

        #[cfg(windows)]
        {
            m.insert_attr("url2pathname".to_string(), url2pathname_val);
            m.insert_attr("pathname2url".to_string(), pathname2url_val);
        }

        #[cfg(not(windows))]
        {
            if let Some(gpe) = m.get_attr_value("getproxies_environment") {
                m.insert_attr("getproxies".to_string(), gpe);
            }
            if let Some(pbe) = m.get_attr_value("proxy_bypass_environment") {
                m.insert_attr("proxy_bypass".to_string(), pbe);
            }
        }

        crate::builtin_modules::_socket::reorder_namespace(&mut m.attrs, &MODULE_ORDER, true);
    }

    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
    }

    // ── Top-level functions ──────────────────────────────────────────────────

    fn urlopen(args) -> Result<Value> {
        request_opener::urlopen(_interp, args)
    }

    fn install_opener(args) -> Result<Value> {
        request_opener::install_opener(_interp, args)
    }

    fn urlretrieve(args) -> Result<Value> {
        request_opener::urlretrieve(_interp, args)
    }

    fn urlcleanup(args) -> Result<Value> {
        request_opener::urlcleanup(_interp, args)
    }

    fn request_host(args) -> Result<Value> {
        request_opener::request_host(_interp, args)
    }

    fn build_opener(args) -> Result<Value> {
        request_opener::build_opener(_interp, args)
    }

    fn _parse_proxy(args) -> Result<Value> {
        handlers::parse_proxy(_interp, args)
    }

    fn parse_keqv_list(args) -> Result<Value> {
        auth::parse_keqv_list(_interp, args)
    }

    fn parse_http_list(args) -> Result<Value> {
        auth::parse_http_list(_interp, args)
    }

    fn _safe_gethostbyname(args) -> Result<Value> {
        handlers::safe_gethostbyname(_interp, args)
    }

    #[cfg(not(windows))]
    fn url2pathname(args) -> Result<Value> {
        legacy::url2pathname_posix(_interp, args)
    }

    #[cfg(not(windows))]
    fn pathname2url(args) -> Result<Value> {
        legacy::pathname2url_posix(_interp, args)
    }

    fn localhost(args) -> Result<Value> {
        legacy::localhost(_interp, args)
    }

    fn thishost(args) -> Result<Value> {
        legacy::thishost(_interp, args)
    }

    fn ftperrors(args) -> Result<Value> {
        legacy::ftperrors(_interp, args)
    }

    fn noheaders(args) -> Result<Value> {
        legacy::noheaders(_interp, args)
    }

    fn getproxies_environment(args) -> Result<Value> {
        legacy::getproxies_environment(_interp, args)
    }

    fn proxy_bypass_environment(args) -> Result<Value> {
        legacy::proxy_bypass_environment(_interp, args)
    }

    fn _proxy_bypass_macosx_sysconf(args) -> Result<Value> {
        legacy::proxy_bypass_macosx_sysconf(_interp, args)
    }

    fn _proxy_bypass_winreg_override(args) -> Result<Value> {
        legacy::proxy_bypass_winreg_override(_interp, args)
    }

    #[cfg(windows)]
    fn getproxies_registry(args) -> Result<Value> {
        legacy::getproxies_registry(_interp, args)
    }

    #[cfg(windows)]
    fn proxy_bypass_registry(args) -> Result<Value> {
        legacy::proxy_bypass_registry(_interp, args)
    }

    #[cfg(windows)]
    fn getproxies(args) -> Result<Value> {
        legacy::getproxies_win(_interp, args)
    }

    #[cfg(windows)]
    fn proxy_bypass(args) -> Result<Value> {
        legacy::proxy_bypass_win(_interp, args)
    }

    // ── Private callable / iterator helpers (removed from module namespace) ──

    #[native_state(ProxyOpenState)]
    class _ProxyOpenCallable {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            proxy: PyValueRef<'_>,
            proxy_type: PyValueRef<'_>,
            meth: PyValueRef<'_>,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                ProxyOpenState {
                    proxy: proxy.0.clone(),
                    proxy_type: proxy_type.0.clone(),
                    meth: meth.0.clone(),
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(args) -> Result<Value> {
            if args.len() < 2 {
                return Err(support::type_error(
                    "<lambda>() missing 1 required positional argument: 'r'",
                ));
            }
            let this = &args[0].value;
            let (mut proxy, mut proxy_type, mut meth) = with_state(this, |st| {
                Ok((st.proxy.clone(), st.proxy_type.clone(), st.meth.clone()))
            })?;
            let mut req_val: Option<Value> = None;
            let mut pos_idx = 0usize;
            for arg in &args[1..] {
                match &arg.name {
                    None => {
                        match pos_idx {
                            0 => req_val = Some(arg.value.clone()),
                            1 => proxy = arg.value.clone(),
                            2 => proxy_type = arg.value.clone(),
                            3 => meth = arg.value.clone(),
                            _ => {
                                return Err(support::type_error(
                                    "<lambda>() takes from 1 to 4 positional arguments",
                                ));
                            }
                        }
                        pos_idx += 1;
                    }
                    Some(name) => match name.as_str() {
                        "r" => req_val = Some(arg.value.clone()),
                        "proxy" => proxy = arg.value.clone(),
                        "type" => proxy_type = arg.value.clone(),
                        "meth" => meth = arg.value.clone(),
                        _ => {
                            return Err(support::type_error(format!(
                                "<lambda>() got an unexpected keyword argument '{name}'"
                            )));
                        }
                    },
                }
            }
            let r = req_val.ok_or_else(|| {
                support::type_error("<lambda>() missing 1 required positional argument: 'r'")
            })?;
            support::call(_interp, meth, &[r, proxy, proxy_type])
        }
    }

    #[native_state(RealmIterState)]
    class _RealmIterator {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            matches_iter: PyValueRef<'_>,
            header: PyValueRef<'_>,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                RealmIterState {
                    matches_iter: matches_iter.0.clone(),
                    header: header.0.clone(),
                    found_challenge: false,
                    exhausted: false,
                },
            )?;
            Ok(Value::none())
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __next__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (exhausted, matches_iter, header, found_challenge) = with_state(self_val.0, |st| {
                Ok((
                    st.exhausted,
                    st.matches_iter.clone(),
                    st.header.clone(),
                    st.found_challenge,
                ))
            })?;
            if exhausted {
                return Err(PyError::named("StopIteration", String::new()));
            }
            let next_mo = support::try_except(
                _interp,
                |interp| {
                    let mo = support::call_builtin(interp, "next", &[matches_iter])?;
                    Ok(Some(mo))
                },
                |_interp, exc| Ok(support::exc_is_builtin(exc, "StopIteration")),
                |_interp, _exc| Ok(None),
            )?;
            if let Some(mo) = next_mo {
                let groups = support::method(_interp, &mo, "groups", &[])?;
                let items = support::unpack_n(_interp, &groups, 3)?;
                let scheme = items[0].clone();
                let quote = items[1].clone();
                let realm = items[2].clone();
                if !support::eq_str(_interp, &quote, "\"")?
                    && !support::eq_str(_interp, &quote, "'")?
                {
                    auth::warn_unquoted_realm(_interp)?;
                }
                with_state_mut(self_val.0, |st| {
                    st.found_challenge = true;
                    Ok(())
                })?;
                return Ok(Value::tuple(vec![scheme, realm]));
            }
            with_state_mut(self_val.0, |st| {
                st.exhausted = true;
                Ok(())
            })?;
            if !found_challenge {
                let scheme = if support::truthy(_interp, &header)? {
                    let parts = support::method(_interp, &header, "split", &[])?;
                    support::getitem(_interp, &parts, Value::int(0))?
                } else {
                    Value::string("")
                };
                return Ok(Value::tuple(vec![scheme, Value::none()]));
            }
            Err(PyError::named("StopIteration", String::new()))
        }
    }

    #[native_state(DigestHashState)]
    class _DigestHashCallable {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            algo: PyValueRef<'_>,
        ) -> Result<Value> {
            let algo_s = support::str_of(_interp, algo.0)?;
            set_state(
                self_val.0,
                DigestHashState {
                    algo: algo_s.as_str().unwrap_or_default().to_string(),
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            x: PyValueRef<'_>,
        ) -> Result<Value> {
            let algo = with_state(self_val.0, |st| Ok(st.algo.clone()))?;
            let encoded = support::method(_interp, x.0, "encode", &[Value::string("ascii")])?;
            let hasher = support::call_global(_interp, &["hashlib", &algo], &[encoded])?;
            support::method(_interp, &hasher, "hexdigest", &[])
        }
    }

    #[native_state(DigestKdState)]
    class _DigestKdCallable {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            h_fn: PyValueRef<'_>,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                DigestKdState {
                    h_fn: h_fn.0.clone(),
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            s: PyValueRef<'_>,
            d: PyValueRef<'_>,
        ) -> Result<Value> {
            let h_fn = with_state(self_val.0, |st| Ok(st.h_fn.clone()))?;
            let joined = support::percent_str(
                _interp,
                "%s:%s",
                Value::tuple(vec![s.0.clone(), d.0.clone()]),
            )?;
            support::call(_interp, h_fn, &[joined])
        }
    }

    // ── Public classes ───────────────────────────────────────────────────────

    class Request {
        fn __init__(args) -> Result<Value> {
            request_opener::req_init(_interp, args)
        }

        fn _get_full_url(args) -> Result<Value> {
            request_opener::req_get_full_url_prop(_interp, args)
        }

        fn _set_full_url(args) -> Result<Value> {
            request_opener::req_set_full_url_prop(_interp, args)
        }

        fn _del_full_url(args) -> Result<Value> {
            request_opener::req_del_full_url_prop(_interp, args)
        }

        fn _get_data(args) -> Result<Value> {
            request_opener::req_get_data_prop(_interp, args)
        }

        fn _set_data(args) -> Result<Value> {
            request_opener::req_set_data_prop(_interp, args)
        }

        fn _del_data(args) -> Result<Value> {
            request_opener::req_del_data_prop(_interp, args)
        }

        fn _parse(args) -> Result<Value> {
            request_opener::req_parse(_interp, args)
        }

        fn get_method(args) -> Result<Value> {
            request_opener::req_get_method(_interp, args)
        }

        fn get_full_url(args) -> Result<Value> {
            request_opener::req_get_full_url(_interp, args)
        }

        fn set_proxy(args) -> Result<Value> {
            request_opener::req_set_proxy(_interp, args)
        }

        fn has_proxy(args) -> Result<Value> {
            request_opener::req_has_proxy(_interp, args)
        }

        fn add_header(args) -> Result<Value> {
            request_opener::req_add_header(_interp, args)
        }

        fn add_unredirected_header(args) -> Result<Value> {
            request_opener::req_add_unredirected_header(_interp, args)
        }

        fn has_header(args) -> Result<Value> {
            request_opener::req_has_header(_interp, args)
        }

        fn get_header(args) -> Result<Value> {
            request_opener::req_get_header(_interp, args)
        }

        fn remove_header(args) -> Result<Value> {
            request_opener::req_remove_header(_interp, args)
        }

        fn header_items(args) -> Result<Value> {
            request_opener::req_header_items(_interp, args)
        }
    }

    class OpenerDirector {
        fn __init__(args) -> Result<Value> {
            request_opener::opener_init(_interp, args)
        }

        fn add_handler(args) -> Result<Value> {
            request_opener::opener_add_handler(_interp, args)
        }

        fn close(args) -> Result<Value> {
            request_opener::opener_close(_interp, args)
        }

        fn _call_chain(args) -> Result<Value> {
            request_opener::opener_call_chain(_interp, args)
        }

        fn open(args) -> Result<Value> {
            request_opener::opener_open(_interp, args)
        }

        fn _open(args) -> Result<Value> {
            request_opener::opener_under_open(_interp, args)
        }

        fn error(args) -> Result<Value> {
            request_opener::opener_error(_interp, args)
        }
    }

    class BaseHandler {
        constants {
            "handler_order" => Value::int(500),
        }

        fn add_parent(args) -> Result<Value> {
            request_opener::base_add_parent(_interp, args)
        }

        fn close(args) -> Result<Value> {
            request_opener::base_close(_interp, args)
        }

        fn __lt__(args) -> Result<Value> {
            request_opener::base_lt(_interp, args)
        }
    }

    class HTTPErrorProcessor {
        constants {
            "__doc__" => Value::string(docs::HTTP_ERROR_PROCESSOR_DOC),
            "handler_order" => Value::int(1000),
        }

        fn http_response(args) -> Result<Value> {
            handlers::http_error_processor_response(_interp, args)
        }
    }

    class HTTPDefaultErrorHandler {
        fn http_error_default(args) -> Result<Value> {
            handlers::http_default_error(_interp, args)
        }
    }

    class HTTPRedirectHandler {
        constants {
            "max_repeats" => Value::int(4),
            "max_redirections" => Value::int(10),
            "inf_msg" => Value::string(
                "The HTTP server returned a redirect error that would \
                 lead to an infinite loop.\n\
                 The last 30x error message was:\n"
            ),
        }

        fn redirect_request(args) -> Result<Value> {
            handlers::redirect_request(_interp, args)
        }

        fn http_error_302(args) -> Result<Value> {
            handlers::redirect_http_error_302(_interp, args)
        }
    }

    class ProxyHandler {
        constants {
            "handler_order" => Value::int(100),
        }

        fn __init__(args) -> Result<Value> {
            handlers::proxy_init(_interp, args)
        }

        fn proxy_open(args) -> Result<Value> {
            handlers::proxy_open(_interp, args)
        }
    }

    class HTTPPasswordMgr {
        fn __init__(args) -> Result<Value> {
            auth::pm_init(_interp, args)
        }

        fn add_password(args) -> Result<Value> {
            auth::pm_add_password(_interp, args)
        }

        fn find_user_password(args) -> Result<Value> {
            auth::pm_find_user_password(_interp, args)
        }

        fn reduce_uri(args) -> Result<Value> {
            auth::pm_reduce_uri(_interp, args)
        }

        fn is_suburi(args) -> Result<Value> {
            auth::pm_is_suburi(_interp, args)
        }
    }

    class HTTPPasswordMgrWithDefaultRealm {
        fn find_user_password(args) -> Result<Value> {
            auth::pm_default_realm_find(_interp, args)
        }
    }

    class HTTPPasswordMgrWithPriorAuth {
        fn __init__(args) -> Result<Value> {
            auth::pm_prior_init(_interp, args)
        }

        fn add_password(args) -> Result<Value> {
            auth::pm_prior_add_password(_interp, args)
        }

        fn update_authenticated(args) -> Result<Value> {
            auth::pm_prior_update_authenticated(_interp, args)
        }

        fn is_authenticated(args) -> Result<Value> {
            auth::pm_prior_is_authenticated(_interp, args)
        }
    }

    class AbstractBasicAuthHandler {
        fn __init__(args) -> Result<Value> {
            auth::basic_init(_interp, args)
        }

        fn _parse_realm(args) -> Result<Value> {
            auth::basic_parse_realm(_interp, args)
        }

        fn http_error_auth_reqed(args) -> Result<Value> {
            auth::basic_http_error_auth_reqed(_interp, args)
        }

        fn retry_http_basic_auth(args) -> Result<Value> {
            auth::basic_retry(_interp, args)
        }

        fn http_request(args) -> Result<Value> {
            auth::basic_http_request(_interp, args)
        }

        fn http_response(args) -> Result<Value> {
            auth::basic_http_response(_interp, args)
        }
    }

    class HTTPBasicAuthHandler {
        constants {
            "auth_header" => Value::string("Authorization"),
        }

        fn http_error_401(args) -> Result<Value> {
            auth::http_basic_error_401(_interp, args)
        }
    }

    class ProxyBasicAuthHandler {
        constants {
            "auth_header" => Value::string("Proxy-authorization"),
        }

        fn http_error_407(args) -> Result<Value> {
            auth::proxy_basic_error_407(_interp, args)
        }
    }

    class AbstractDigestAuthHandler {
        fn __init__(args) -> Result<Value> {
            auth::digest_init(_interp, args)
        }

        fn reset_retry_count(args) -> Result<Value> {
            auth::digest_reset_retry_count(_interp, args)
        }

        fn http_error_auth_reqed(args) -> Result<Value> {
            auth::digest_http_error_auth_reqed(_interp, args)
        }

        fn retry_http_digest_auth(args) -> Result<Value> {
            auth::digest_retry(_interp, args)
        }

        fn get_cnonce(args) -> Result<Value> {
            auth::digest_get_cnonce(_interp, args)
        }

        fn get_authorization(args) -> Result<Value> {
            auth::digest_get_authorization(_interp, args)
        }

        fn get_algorithm_impls(args) -> Result<Value> {
            auth::digest_get_algorithm_impls(_interp, args)
        }

        fn get_entity_digest(args) -> Result<Value> {
            auth::digest_get_entity_digest(_interp, args)
        }
    }

    class HTTPDigestAuthHandler {
        constants {
            "__doc__" => Value::string(docs::HTTP_DIGEST_AUTH_HANDLER_DOC),
            "auth_header" => Value::string("Authorization"),
            "handler_order" => Value::int(490),
        }

        fn http_error_401(args) -> Result<Value> {
            auth::http_digest_error_401(_interp, args)
        }
    }

    class ProxyDigestAuthHandler {
        constants {
            "auth_header" => Value::string("Proxy-Authorization"),
            "handler_order" => Value::int(490),
        }

        fn http_error_407(args) -> Result<Value> {
            auth::proxy_digest_error_407(_interp, args)
        }
    }

    class AbstractHTTPHandler {
        fn __init__(args) -> Result<Value> {
            handlers::abs_http_init(_interp, args)
        }

        fn set_http_debuglevel(args) -> Result<Value> {
            handlers::abs_http_set_debuglevel(_interp, args)
        }

        fn _get_content_length(args) -> Result<Value> {
            handlers::abs_http_get_content_length(_interp, args)
        }

        fn do_request_(args) -> Result<Value> {
            handlers::abs_http_do_request(_interp, args)
        }

        fn do_open(args) -> Result<Value> {
            handlers::abs_http_do_open(_interp, args)
        }
    }

    class HTTPHandler {
        fn http_open(args) -> Result<Value> {
            handlers::http_open(_interp, args)
        }
    }

    class HTTPSHandler {
        fn __init__(args) -> Result<Value> {
            handlers::https_init(_interp, args)
        }

        fn https_open(args) -> Result<Value> {
            handlers::https_open(_interp, args)
        }
    }

    class HTTPCookieProcessor {
        fn __init__(args) -> Result<Value> {
            handlers::cookie_init(_interp, args)
        }

        fn http_request(args) -> Result<Value> {
            handlers::cookie_http_request(_interp, args)
        }

        fn http_response(args) -> Result<Value> {
            handlers::cookie_http_response(_interp, args)
        }
    }

    class UnknownHandler {
        fn unknown_open(args) -> Result<Value> {
            handlers::unknown_open(_interp, args)
        }
    }

    class FileHandler {
        constants {
            "names" => Value::none(),
        }

        fn file_open(args) -> Result<Value> {
            handlers::file_open(_interp, args)
        }

        fn get_names(args) -> Result<Value> {
            handlers::file_get_names(_interp, args)
        }

        fn open_local_file(args) -> Result<Value> {
            handlers::file_open_local_file(_interp, args)
        }
    }

    class FTPHandler {
        fn ftp_open(args) -> Result<Value> {
            handlers::ftp_open(_interp, args)
        }

        fn connect_ftp(args) -> Result<Value> {
            handlers::ftp_connect(_interp, args)
        }
    }

    class CacheFTPHandler {
        fn __init__(args) -> Result<Value> {
            handlers::cache_ftp_init(_interp, args)
        }

        #[py_name = "setTimeout"]
        fn set_timeout(args) -> Result<Value> {
            handlers::cache_ftp_set_timeout(_interp, args)
        }

        #[py_name = "setMaxConns"]
        fn set_max_conns(args) -> Result<Value> {
            handlers::cache_ftp_set_max_conns(_interp, args)
        }

        fn connect_ftp(args) -> Result<Value> {
            handlers::cache_ftp_connect(_interp, args)
        }

        fn check_cache(args) -> Result<Value> {
            handlers::cache_ftp_check_cache(_interp, args)
        }

        fn clear_cache(args) -> Result<Value> {
            handlers::cache_ftp_clear_cache(_interp, args)
        }
    }

    class DataHandler {
        fn data_open(args) -> Result<Value> {
            handlers::data_open(_interp, args)
        }
    }

    class URLopener {
        constants {
            "__doc__" => Value::string(docs::URLOPENER_DOC),
            "_URLopener__tempfiles" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            legacy::urlopener_init(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            legacy::urlopener_del(_interp, args)
        }

        fn close(args) -> Result<Value> {
            legacy::urlopener_close(_interp, args)
        }

        fn cleanup(args) -> Result<Value> {
            legacy::urlopener_cleanup(_interp, args)
        }

        fn addheader(args) -> Result<Value> {
            legacy::urlopener_addheader(_interp, args)
        }

        fn open(args) -> Result<Value> {
            legacy::urlopener_open(_interp, args)
        }

        fn open_unknown(args) -> Result<Value> {
            legacy::urlopener_open_unknown(_interp, args)
        }

        fn open_unknown_proxy(args) -> Result<Value> {
            legacy::urlopener_open_unknown_proxy(_interp, args)
        }

        fn retrieve(args) -> Result<Value> {
            legacy::urlopener_retrieve(_interp, args)
        }

        fn _open_generic_http(args) -> Result<Value> {
            legacy::urlopener_open_generic_http(_interp, args)
        }

        fn open_http(args) -> Result<Value> {
            legacy::urlopener_open_http(_interp, args)
        }

        fn http_error(args) -> Result<Value> {
            legacy::urlopener_http_error(_interp, args)
        }

        fn http_error_default(args) -> Result<Value> {
            legacy::urlopener_http_error_default(_interp, args)
        }

        fn _https_connection(args) -> Result<Value> {
            legacy::urlopener_https_connection(_interp, args)
        }

        fn open_https(args) -> Result<Value> {
            legacy::urlopener_open_https(_interp, args)
        }

        fn open_file(args) -> Result<Value> {
            legacy::urlopener_open_file(_interp, args)
        }

        fn open_local_file(args) -> Result<Value> {
            legacy::urlopener_open_local_file(_interp, args)
        }

        fn open_ftp(args) -> Result<Value> {
            legacy::urlopener_open_ftp(_interp, args)
        }

        fn open_data(args) -> Result<Value> {
            legacy::urlopener_open_data(_interp, args)
        }
    }

    class FancyURLopener {
        constants {
            "__doc__" => Value::string(docs::FANCY_URLOPENER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            legacy::fancy_init(_interp, args)
        }

        fn http_error_default(args) -> Result<Value> {
            legacy::fancy_http_error_default(_interp, args)
        }

        fn http_error_302(args) -> Result<Value> {
            legacy::fancy_http_error_302(_interp, args)
        }

        fn redirect_internal(args) -> Result<Value> {
            legacy::fancy_redirect_internal(_interp, args)
        }

        fn http_error_301(args) -> Result<Value> {
            legacy::fancy_http_error_301_303(_interp, args)
        }

        fn http_error_303(args) -> Result<Value> {
            legacy::fancy_http_error_301_303(_interp, args)
        }

        fn http_error_307(args) -> Result<Value> {
            legacy::fancy_http_error_307(_interp, args)
        }

        fn http_error_308(args) -> Result<Value> {
            legacy::fancy_http_error_308(_interp, args)
        }

        fn http_error_401(args) -> Result<Value> {
            legacy::fancy_http_error_401(_interp, args)
        }

        fn http_error_407(args) -> Result<Value> {
            legacy::fancy_http_error_407(_interp, args)
        }

        fn retry_proxy_http_basic_auth(args) -> Result<Value> {
            legacy::fancy_retry_proxy_http(_interp, args)
        }

        fn retry_proxy_https_basic_auth(args) -> Result<Value> {
            legacy::fancy_retry_proxy_https(_interp, args)
        }

        fn retry_http_basic_auth(args) -> Result<Value> {
            legacy::fancy_retry_http(_interp, args)
        }

        fn retry_https_basic_auth(args) -> Result<Value> {
            legacy::fancy_retry_https(_interp, args)
        }

        fn get_user_passwd(args) -> Result<Value> {
            legacy::fancy_get_user_passwd(_interp, args)
        }

        fn prompt_user_passwd(args) -> Result<Value> {
            legacy::fancy_prompt_user_passwd(_interp, args)
        }
    }

    class ftpwrapper {
        constants {
            "__doc__" => Value::string(docs::FTPWRAPPER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            handlers::ftpwrapper_init(_interp, args)
        }

        fn init(args) -> Result<Value> {
            handlers::ftpwrapper_do_init(_interp, args)
        }

        fn retrfile(args) -> Result<Value> {
            handlers::ftpwrapper_retrfile(_interp, args)
        }

        fn endtransfer(args) -> Result<Value> {
            handlers::ftpwrapper_endtransfer(_interp, args)
        }

        fn close(args) -> Result<Value> {
            handlers::ftpwrapper_close(_interp, args)
        }

        fn file_close(args) -> Result<Value> {
            handlers::ftpwrapper_file_close(_interp, args)
        }

        fn real_close(args) -> Result<Value> {
            handlers::ftpwrapper_real_close(_interp, args)
        }
    }
}
