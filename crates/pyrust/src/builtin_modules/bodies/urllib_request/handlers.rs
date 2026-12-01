//! Protocol and error handlers for `urllib.request`:
//! `HTTPErrorProcessor`, `HTTPDefaultErrorHandler`, `HTTPRedirectHandler`,
//! `ProxyHandler`, `AbstractHTTPHandler`, `HTTPHandler`, `HTTPSHandler`,
//! `HTTPCookieProcessor`, `UnknownHandler`, `FileHandler`, `FTPHandler`,
//! `CacheFTPHandler`, `ftpwrapper`, and `DataHandler`.

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value};

use super::support::{
    self, attr, binary, call, call_builtin, call_expanded, call_global, call_global_kw, compare,
    contains, delitem, eq_str, exc_is_any, exc_is_builtin, falsy, getitem, global, global_path,
    hasattr, is_str, len_of, method, method_kw, on_error, percent_str, raise_from, raise_global,
    repr_of, set_attr, setitem, sig, str_of, truthy, try_except, try_finally, type_error, unpack2,
    value_error,
};

// ── Signatures ───────────────────────────────────────────────────────────────

const SIG_HTTP_ERR_PROC_RESP: Sig = sig(
    "HTTPErrorProcessor.http_response",
    &["self", "request", "response"],
    0,
);
const SIG_HTTP_DEFAULT_ERR: Sig = sig(
    "HTTPDefaultErrorHandler.http_error_default",
    &["self", "req", "fp", "code", "msg", "hdrs"],
    0,
);
const SIG_REDIRECT_REQ: Sig = sig(
    "HTTPRedirectHandler.redirect_request",
    &["self", "req", "fp", "code", "msg", "headers", "newurl"],
    0,
);
const SIG_REDIRECT_302: Sig = sig(
    "HTTPRedirectHandler.http_error_302",
    &["self", "req", "fp", "code", "msg", "headers"],
    0,
);
const SIG_PARSE_PROXY: Sig = sig("_parse_proxy", &["proxy"], 0);
const SIG_PROXY_INIT: Sig = sig("ProxyHandler.__init__", &["self", "proxies"], 1);
const SIG_PROXY_OPEN: Sig = sig(
    "ProxyHandler.proxy_open",
    &["self", "req", "proxy", "type"],
    0,
);
const SIG_ABS_HTTP_INIT: Sig = sig("AbstractHTTPHandler.__init__", &["self", "debuglevel"], 1);
const SIG_ABS_HTTP_SET_DEBUG: Sig = sig(
    "AbstractHTTPHandler.set_http_debuglevel",
    &["self", "level"],
    0,
);
const SIG_ABS_HTTP_GET_CL: Sig = sig(
    "AbstractHTTPHandler._get_content_length",
    &["self", "request"],
    0,
);
const SIG_ABS_HTTP_DO_REQ: Sig = sig("AbstractHTTPHandler.do_request_", &["self", "request"], 0);
const SIG_ABS_HTTP_DO_OPEN: Sig = Sig {
    qualname: "AbstractHTTPHandler.do_open",
    params: &["self", "http_class", "req"],
    defaults: 0,
    kwonly: &[],
    var_kw: true,
};
const SIG_HTTP_OPEN: Sig = sig("HTTPHandler.http_open", &["self", "req"], 0);
const SIG_HTTPS_INIT: Sig = sig(
    "HTTPSHandler.__init__",
    &["self", "debuglevel", "context", "check_hostname"],
    3,
);
const SIG_HTTPS_OPEN: Sig = sig("HTTPSHandler.https_open", &["self", "req"], 0);
const SIG_COOKIE_INIT: Sig = sig("HTTPCookieProcessor.__init__", &["self", "cookiejar"], 1);
const SIG_COOKIE_REQ: Sig = sig("HTTPCookieProcessor.http_request", &["self", "request"], 0);
const SIG_COOKIE_RESP: Sig = sig(
    "HTTPCookieProcessor.http_response",
    &["self", "request", "response"],
    0,
);
const SIG_UNKNOWN_OPEN: Sig = sig("UnknownHandler.unknown_open", &["self", "req"], 0);
const SIG_FILE_OPEN: Sig = sig("FileHandler.file_open", &["self", "req"], 0);
const SIG_FILE_GET_NAMES: Sig = sig("FileHandler.get_names", &["self"], 0);
const SIG_FILE_OPEN_LOCAL: Sig = sig("FileHandler.open_local_file", &["self", "req"], 0);
const SIG_SAFE_GHBN: Sig = sig("_safe_gethostbyname", &["host"], 0);
const SIG_FTP_OPEN: Sig = sig("FTPHandler.ftp_open", &["self", "req"], 0);
const SIG_FTP_CONNECT: Sig = sig(
    "FTPHandler.connect_ftp",
    &["self", "user", "passwd", "host", "port", "dirs", "timeout"],
    0,
);
const SIG_CACHE_FTP_INIT: Sig = sig("CacheFTPHandler.__init__", &["self"], 0);
const SIG_CACHE_FTP_SET_TIMEOUT: Sig = sig("CacheFTPHandler.setTimeout", &["self", "t"], 0);
const SIG_CACHE_FTP_SET_MAX: Sig = sig("CacheFTPHandler.setMaxConns", &["self", "m"], 0);
const SIG_CACHE_FTP_CHECK: Sig = sig("CacheFTPHandler.check_cache", &["self"], 0);
const SIG_CACHE_FTP_CLEAR: Sig = sig("CacheFTPHandler.clear_cache", &["self"], 0);
const SIG_DATA_OPEN: Sig = sig("DataHandler.data_open", &["self", "req"], 0);

const SIG_FTPWRAPPER_INIT: Sig = sig(
    "ftpwrapper.__init__",
    &[
        "self",
        "user",
        "passwd",
        "host",
        "port",
        "dirs",
        "timeout",
        "persistent",
    ],
    2,
);
const SIG_FTPWRAPPER_SELF: Sig = sig("ftpwrapper", &["self"], 0);
const SIG_FTPWRAPPER_RETRFILE: Sig = sig("ftpwrapper.retrfile", &["self", "file", "type"], 0);

// ── HTTPErrorProcessor & HTTPDefaultErrorHandler ─────────────────────────────

pub(super) fn http_error_processor_response(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTP_ERR_PROC_RESP, args)?;
    let this = b.take_or_none(0);
    let request = b.take_or_none(1);
    let mut response = b.take_or_none(2);

    let code = attr(interp, &response, "code")?;
    let msg = attr(interp, &response, "msg")?;
    let hdrs = method(interp, &response, "info", &[])?;

    let is_2xx = compare(interp, &Value::int(200), BinaryOp::Le, &code)?
        && compare(interp, &code, BinaryOp::Lt, &Value::int(300))?;
    if !is_2xx {
        let parent = attr(interp, &this, "parent")?;
        response = method(
            interp,
            &parent,
            "error",
            &[Value::string("http"), request, response, code, msg, hdrs],
        )?;
    }
    Ok(response)
}

pub(super) fn http_default_error(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTP_DEFAULT_ERR, args)?;
    let _this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let code = b.take_or_none(3);
    let msg = b.take_or_none(4);
    let hdrs = b.take_or_none(5);

    let url = attr(interp, &req, "full_url")?;
    Err(raise_global(
        interp,
        "HTTPError",
        &[url, code, msg, hdrs, fp],
    ))
}

// ── HTTPRedirectHandler ──────────────────────────────────────────────────────

pub(super) fn redirect_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REDIRECT_REQ, args)?;
    let _this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let code = b.take_or_none(3);
    let msg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let newurl = b.take_or_none(6);

    let m = method(interp, &req, "get_method", &[])?;
    let code_301_308 = [301, 302, 303, 307, 308]
        .iter()
        .try_fold(false, |acc, &c| {
            Ok::<bool, PyError>(acc || compare(interp, &code, BinaryOp::Eq, &Value::int(c))?)
        })?;
    let code_301_303 = [301, 302, 303].iter().try_fold(false, |acc, &c| {
        Ok::<bool, PyError>(acc || compare(interp, &code, BinaryOp::Eq, &Value::int(c))?)
    })?;
    let is_get_head = eq_str(interp, &m, "GET")? || eq_str(interp, &m, "HEAD")?;
    let is_post = eq_str(interp, &m, "POST")?;

    if !((code_301_308 && is_get_head) || (code_301_303 && is_post)) {
        let url = attr(interp, &req, "full_url")?;
        return Err(raise_global(
            interp,
            "HTTPError",
            &[url, code, msg, headers, fp],
        ));
    }

    let newurl = method(
        interp,
        &newurl,
        "replace",
        &[Value::string(" "), Value::string("%20")],
    )?;

    let req_headers = attr(interp, &req, "headers")?;
    let items_view = method(interp, &req_headers, "items", &[])?;
    let newheaders = Value::dict(PyDict::default());
    for pair in interp.collect_iterable(&items_view)? {
        let (k, v) = unpack2(interp, &pair)?;
        let low = method(interp, &k, "lower", &[])?;
        if !eq_str(interp, &low, "content-length")? && !eq_str(interp, &low, "content-type")? {
            setitem(interp, &newheaders, k, v)?;
        }
    }

    let origin = attr(interp, &req, "origin_req_host")?;
    call_global_kw(
        interp,
        &["Request"],
        &[newurl],
        &[
            ("headers", newheaders),
            ("origin_req_host", origin),
            ("unverifiable", Value::bool_(true)),
        ],
    )
}

pub(super) fn redirect_http_error_302(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REDIRECT_302, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let code = b.take_or_none(3);
    let msg = b.take_or_none(4);
    let headers = b.take_or_none(5);

    let newurl = if contains(interp, &Value::string("location"), &headers)? {
        getitem(interp, &headers, Value::string("location"))?
    } else if contains(interp, &Value::string("uri"), &headers)? {
        getitem(interp, &headers, Value::string("uri"))?
    } else {
        return Ok(Value::none());
    };

    let urlparts = call_global(interp, &["urlparse"], std::slice::from_ref(&newurl))?;
    let scheme = attr(interp, &urlparts, "scheme")?;
    let allowed = eq_str(interp, &scheme, "http")?
        || eq_str(interp, &scheme, "https")?
        || eq_str(interp, &scheme, "ftp")?
        || eq_str(interp, &scheme, "")?;
    if !allowed {
        let err_msg = percent_str(
            interp,
            "%s - Redirection to url '%s' is not allowed",
            Value::tuple(vec![msg, newurl.clone()]),
        )?;
        return Err(raise_global(
            interp,
            "HTTPError",
            &[newurl, code, err_msg, headers, fp],
        ));
    }

    let path = attr(interp, &urlparts, "path")?;
    let netloc = attr(interp, &urlparts, "netloc")?;
    let parts_for_unparse = if falsy(interp, &path)? && truthy(interp, &netloc)? {
        let lst = call_builtin(interp, "list", &[urlparts])?;
        setitem(interp, &lst, Value::int(2), Value::string("/"))?;
        lst
    } else {
        urlparts
    };
    let mut newurl = call_global(interp, &["urlunparse"], &[parts_for_unparse])?;

    let punctuation = global_path(interp, &["string", "punctuation"])?;
    newurl = call_global_kw(
        interp,
        &["quote"],
        &[newurl],
        &[
            ("encoding", Value::string("iso-8859-1")),
            ("safe", punctuation),
        ],
    )?;
    let full_url = attr(interp, &req, "full_url")?;
    newurl = call_global(interp, &["urljoin"], &[full_url, newurl])?;

    let new = method(
        interp,
        &this,
        "redirect_request",
        &[
            req.clone(),
            fp.clone(),
            code.clone(),
            msg.clone(),
            headers.clone(),
            newurl.clone(),
        ],
    )?;
    if new.is_none() {
        return Ok(Value::none());
    }

    // Loop detection
    let visited = if hasattr(interp, &req, "redirect_dict")? {
        let v = attr(interp, &req, "redirect_dict")?;
        set_attr(interp, &new, "redirect_dict", v.clone())?;
        let count = method(interp, &v, "get", &[newurl.clone(), Value::int(0)])?;
        let max_repeats = attr(interp, &this, "max_repeats")?;
        let max_redirs = attr(interp, &this, "max_redirections")?;
        let visited_len = Value::int(len_of(interp, &v)?);
        if compare(interp, &count, BinaryOp::Ge, &max_repeats)?
            || compare(interp, &visited_len, BinaryOp::Ge, &max_redirs)?
        {
            let inf_msg = attr(interp, &this, "inf_msg")?;
            let full_msg = binary(interp, &inf_msg, BinaryOp::Add, &msg)?;
            let req_url = attr(interp, &req, "full_url")?;
            return Err(raise_global(
                interp,
                "HTTPError",
                &[req_url, code, full_msg, headers, fp],
            ));
        }
        v
    } else {
        let v = Value::dict(PyDict::default());
        set_attr(interp, &req, "redirect_dict", v.clone())?;
        set_attr(interp, &new, "redirect_dict", v.clone())?;
        v
    };

    let prev = method(interp, &visited, "get", &[newurl.clone(), Value::int(0)])?;
    let next = binary(interp, &prev, BinaryOp::Add, &Value::int(1))?;
    setitem(interp, &visited, newurl, next)?;

    method(interp, &fp, "read", &[])?;
    method(interp, &fp, "close", &[])?;

    let parent = attr(interp, &this, "parent")?;
    let timeout = attr(interp, &req, "timeout")?;
    method_kw(interp, &parent, "open", &[new], &[("timeout", timeout)])
}

// ── _parse_proxy & ProxyHandler ──────────────────────────────────────────────

pub(super) fn parse_proxy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PARSE_PROXY, args)?;
    let proxy = b.take_or_none(0);

    let split = call_global(interp, &["_splittype"], std::slice::from_ref(&proxy))?;
    let (mut scheme, r_scheme) = unpack2(interp, &split)?;
    let r_str = str_of(interp, &r_scheme)?;
    let r_s = r_str.as_str().unwrap_or_default();

    let authority = if !r_s.starts_with('/') {
        scheme = Value::none();
        proxy
    } else {
        if !r_s.starts_with("//") {
            let r = repr_of(interp, &proxy)?;
            return Err(value_error(format!("proxy URL with no authority: {r}")));
        }
        let end = if let Some(at_pos) = r_s.find('@') {
            r_s[at_pos..].find('/').map(|rel| at_pos + rel)
        } else {
            r_s[2..].find('/').map(|rel| 2 + rel)
        };
        let auth_slice = match end {
            Some(e) => &r_s[2..e],
            None => &r_s[2..],
        };
        Value::string(auth_slice)
    };

    let user_split = call_global(interp, &["_splituser"], &[authority])?;
    let (userinfo, hostport) = unpack2(interp, &user_split)?;
    let (user, password) = if !userinfo.is_none() {
        let pw_split = call_global(interp, &["_splitpasswd"], &[userinfo])?;
        unpack2(interp, &pw_split)?
    } else {
        (Value::none(), Value::none())
    };
    Ok(Value::tuple(vec![scheme, user, password, hostport]))
}

pub(super) fn proxy_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PROXY_INIT, args)?;
    let this = b.take_or_none(0);
    let proxies = match b.take(1) {
        Some(p) if !p.is_none() => p,
        _ => call_global(interp, &["getproxies"], &[])?,
    };

    if !hasattr(interp, &proxies, "keys")? {
        return Err(PyError::named(
            "AssertionError",
            "proxies must be a mapping".to_string(),
        ));
    }
    set_attr(interp, &this, "proxies", proxies.clone())?;

    let proxy_open_meth = attr(interp, &this, "proxy_open")?;
    let callable_cls = support::proxy_open_cls()?;
    let items_view = method(interp, &proxies, "items", &[])?;
    for pair in interp.collect_iterable(&items_view)? {
        let (scheme_val, url) = unpack2(interp, &pair)?;
        let low = method(interp, &scheme_val, "lower", &[])?;
        let low_s = str_of(interp, &low)?;
        let attr_name = format!("{}_open", low_s.as_str().unwrap_or_default());
        let cb = call(
            interp,
            callable_cls.clone(),
            &[url, low, proxy_open_meth.clone()],
        )?;
        set_attr(interp, &this, &attr_name, cb)?;
    }
    Ok(Value::none())
}

pub(super) fn proxy_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PROXY_OPEN, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let proxy = b.take_or_none(2);
    let _ptype = b.take_or_none(3);

    let orig_type = attr(interp, &req, "type")?;
    let parsed = call_global(interp, &["_parse_proxy"], &[proxy])?;
    let parts = support::unpack_n(interp, &parsed, 4)?;
    let mut proxy_type = parts[0].clone();
    let user = parts[1].clone();
    let password = parts[2].clone();
    let mut hostport = parts[3].clone();

    if proxy_type.is_none() {
        proxy_type = orig_type.clone();
    }

    let req_host = attr(interp, &req, "host")?;
    if truthy(interp, &req_host)? {
        let bypass = call_global(interp, &["proxy_bypass"], &[req_host])?;
        if truthy(interp, &bypass)? {
            return Ok(Value::none());
        }
    }

    if truthy(interp, &user)? && truthy(interp, &password)? {
        let u = call_global(interp, &["unquote"], &[user])?;
        let p = call_global(interp, &["unquote"], &[password])?;
        let user_pass = percent_str(interp, "%s:%s", Value::tuple(vec![u, p]))?;
        let encoded = method(interp, &user_pass, "encode", &[])?;
        let b64 = call_global(interp, &["base64", "b64encode"], &[encoded])?;
        let creds = method(interp, &b64, "decode", &[Value::string("ascii")])?;
        let hdr_val = binary(interp, &Value::string("Basic "), BinaryOp::Add, &creds)?;
        method(
            interp,
            &req,
            "add_header",
            &[Value::string("Proxy-authorization"), hdr_val],
        )?;
    }

    hostport = call_global(interp, &["unquote"], &[hostport])?;
    method(interp, &req, "set_proxy", &[hostport, proxy_type.clone()])?;
    if compare(interp, &orig_type, BinaryOp::Eq, &proxy_type)?
        || eq_str(interp, &orig_type, "https")?
    {
        Ok(Value::none())
    } else {
        let parent = attr(interp, &this, "parent")?;
        let timeout = attr(interp, &req, "timeout")?;
        method_kw(interp, &parent, "open", &[req], &[("timeout", timeout)])
    }
}

// ── AbstractHTTPHandler, HTTPHandler, HTTPSHandler ───────────────────────────

pub(super) fn abs_http_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_ABS_HTTP_INIT, args)?;
    let this = b.take_or_none(0);
    let debuglevel = match b.take(1) {
        Some(v) if !v.is_none() => v,
        _ => global_path(interp, &["http", "client", "HTTPConnection", "debuglevel"])?,
    };
    set_attr(interp, &this, "_debuglevel", debuglevel)?;
    Ok(Value::none())
}

pub(super) fn abs_http_set_debuglevel(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_ABS_HTTP_SET_DEBUG, args)?;
    let this = b.take_or_none(0);
    let level = b.take_or_none(1);
    set_attr(interp, &this, "_debuglevel", level)?;
    Ok(Value::none())
}

pub(super) fn abs_http_get_content_length(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_ABS_HTTP_GET_CL, args)?;
    let _this = b.take_or_none(0);
    let request = b.take_or_none(1);
    let data = attr(interp, &request, "data")?;
    let req_method = method(interp, &request, "get_method", &[])?;
    call_global(
        interp,
        &["http", "client", "HTTPConnection", "_get_content_length"],
        &[data, req_method],
    )
}

pub(super) fn abs_http_do_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_ABS_HTTP_DO_REQ, args)?;
    let this = b.take_or_none(0);
    let request = b.take_or_none(1);

    let host = attr(interp, &request, "host")?;
    if falsy(interp, &host)? {
        return Err(raise_global(
            interp,
            "URLError",
            &[Value::string("no host given")],
        ));
    }

    let data = attr(interp, &request, "data")?;
    if !data.is_none() {
        if is_str(interp, &data)? {
            return Err(type_error(
                "POST data should be bytes, an iterable of bytes, \
                 or a file object. It cannot be of type str.",
            ));
        }
        let has_ct = method(
            interp,
            &request,
            "has_header",
            &[Value::string("Content-type")],
        )?;
        if falsy(interp, &has_ct)? {
            method(
                interp,
                &request,
                "add_unredirected_header",
                &[
                    Value::string("Content-type"),
                    Value::string("application/x-www-form-urlencoded"),
                ],
            )?;
        }
        let has_cl = method(
            interp,
            &request,
            "has_header",
            &[Value::string("Content-length")],
        )?;
        let has_te = method(
            interp,
            &request,
            "has_header",
            &[Value::string("Transfer-encoding")],
        )?;
        if falsy(interp, &has_cl)? && falsy(interp, &has_te)? {
            let cl = method(
                interp,
                &this,
                "_get_content_length",
                std::slice::from_ref(&request),
            )?;
            if !cl.is_none() {
                let cl_s = str_of(interp, &cl)?;
                method(
                    interp,
                    &request,
                    "add_unredirected_header",
                    &[Value::string("Content-length"), cl_s],
                )?;
            } else {
                method(
                    interp,
                    &request,
                    "add_unredirected_header",
                    &[Value::string("Transfer-encoding"), Value::string("chunked")],
                )?;
            }
        }
    }

    let mut sel_host = host;
    let has_proxy = method(interp, &request, "has_proxy", &[])?;
    if truthy(interp, &has_proxy)? {
        let selector = attr(interp, &request, "selector")?;
        let st = call_global(interp, &["_splittype"], &[selector])?;
        let (_scheme, sel) = unpack2(interp, &st)?;
        let sh = call_global(interp, &["_splithost"], &[sel])?;
        let (h, _path) = unpack2(interp, &sh)?;
        sel_host = h;
    }

    let has_host = method(interp, &request, "has_header", &[Value::string("Host")])?;
    if falsy(interp, &has_host)? {
        method(
            interp,
            &request,
            "add_unredirected_header",
            &[Value::string("Host"), sel_host],
        )?;
    }

    let parent = attr(interp, &this, "parent")?;
    let addheaders = attr(interp, &parent, "addheaders")?;
    for pair in interp.collect_iterable(&addheaders)? {
        let (name, value) = unpack2(interp, &pair)?;
        let cap = method(interp, &name, "capitalize", &[])?;
        let has = method(interp, &request, "has_header", std::slice::from_ref(&cap))?;
        if falsy(interp, &has)? {
            method(interp, &request, "add_unredirected_header", &[cap, value])?;
        }
    }

    Ok(request)
}

pub(super) fn abs_http_do_open(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_ABS_HTTP_DO_OPEN, args)?;
    let this = b.take_or_none(0);
    let http_class = b.take_or_none(1);
    let req = b.take_or_none(2);
    let mut conn_kw = b.var_kw;

    let host = attr(interp, &req, "host")?;
    if falsy(interp, &host)? {
        return Err(raise_global(
            interp,
            "URLError",
            &[Value::string("no host given")],
        ));
    }

    let timeout = attr(interp, &req, "timeout")?;
    conn_kw.insert(0, ("timeout".to_string(), timeout));
    let h = call_expanded(interp, http_class, vec![host], conn_kw)?;
    let dbg = attr(interp, &this, "_debuglevel")?;
    method(interp, &h, "set_debuglevel", &[dbg])?;

    let unred = attr(interp, &req, "unredirected_hdrs")?;
    let headers = call_builtin(interp, "dict", &[unred])?;
    let req_hdrs = attr(interp, &req, "headers")?;
    let req_items = method(interp, &req_hdrs, "items", &[])?;
    for pair in interp.collect_iterable(&req_items)? {
        let (k, v) = unpack2(interp, &pair)?;
        if !contains(interp, &k, &headers)? {
            setitem(interp, &headers, k, v)?;
        }
    }

    setitem(
        interp,
        &headers,
        Value::string("Connection"),
        Value::string("close"),
    )?;

    let titled = Value::dict(PyDict::default());
    let hdr_items = method(interp, &headers, "items", &[])?;
    for pair in interp.collect_iterable(&hdr_items)? {
        let (k, v) = unpack2(interp, &pair)?;
        let tk = method(interp, &k, "title", &[])?;
        setitem(interp, &titled, tk, v)?;
    }

    let tunnel_host = attr(interp, &req, "_tunnel_host")?;
    if truthy(interp, &tunnel_host)? {
        let tunnel_headers = Value::dict(PyDict::default());
        let proxy_auth_key = Value::string("Proxy-Authorization");
        if contains(interp, &proxy_auth_key, &titled)? {
            let val = getitem(interp, &titled, proxy_auth_key.clone())?;
            setitem(interp, &tunnel_headers, proxy_auth_key.clone(), val)?;
            delitem(interp, &titled, proxy_auth_key)?;
        }
        method_kw(
            interp,
            &h,
            "set_tunnel",
            &[tunnel_host],
            &[("headers", tunnel_headers)],
        )?;
    }

    let r = on_error(
        interp,
        |interp| {
            let req_method = method(interp, &req, "get_method", &[])?;
            let selector = attr(interp, &req, "selector")?;
            let data = attr(interp, &req, "data")?;
            let encode_chunked = method(
                interp,
                &req,
                "has_header",
                &[Value::string("Transfer-encoding")],
            )?;
            try_except(
                interp,
                |interp| {
                    method_kw(
                        interp,
                        &h,
                        "request",
                        &[req_method, selector, data, titled],
                        &[("encode_chunked", encode_chunked)],
                    )
                },
                |_interp, exc| Ok(exc_is_builtin(exc, "OSError")),
                |interp, exc| Err(raise_global(interp, "URLError", std::slice::from_ref(exc))),
            )?;
            method(interp, &h, "getresponse", &[])
        },
        |interp| {
            method(interp, &h, "close", &[])?;
            Ok(())
        },
    )?;

    let sock = attr(interp, &h, "sock")?;
    if truthy(interp, &sock)? {
        method(interp, &sock, "close", &[])?;
        set_attr(interp, &h, "sock", Value::none())?;
    }

    let full_url = method(interp, &req, "get_full_url", &[])?;
    let reason = attr(interp, &r, "reason")?;
    set_attr(interp, &r, "url", full_url)?;
    set_attr(interp, &r, "msg", reason)?;
    Ok(r)
}

pub(super) fn http_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTP_OPEN, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let conn_cls = global_path(interp, &["http", "client", "HTTPConnection"])?;
    method(interp, &this, "do_open", &[conn_cls, req])
}

pub(super) fn https_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTPS_INIT, args)?;
    let this = b.take_or_none(0);
    let debuglevel = match b.take(1) {
        Some(v) if !v.is_none() => v,
        _ => global_path(interp, &["http", "client", "HTTPSConnection", "debuglevel"])?,
    };
    let mut context = b.take_or_none(2);
    let check_hostname = b.take_or_none(3);

    let abs_init = global_path(interp, &["AbstractHTTPHandler", "__init__"])?;
    call(interp, abs_init, &[this.clone(), debuglevel])?;

    if context.is_none() {
        let http_version =
            global_path(interp, &["http", "client", "HTTPSConnection", "_http_vsn"])?;
        context = call_global(
            interp,
            &["http", "client", "_create_https_context"],
            &[http_version],
        )?;
    }
    if !check_hostname.is_none() {
        set_attr(interp, &context, "check_hostname", check_hostname)?;
    }
    set_attr(interp, &this, "_context", context)?;
    Ok(Value::none())
}

pub(super) fn https_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTPS_OPEN, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let conn_cls = global_path(interp, &["http", "client", "HTTPSConnection"])?;
    let context = attr(interp, &this, "_context")?;
    method_kw(
        interp,
        &this,
        "do_open",
        &[conn_cls, req],
        &[("context", context)],
    )
}

// ── HTTPCookieProcessor & UnknownHandler ─────────────────────────────────────

pub(super) fn cookie_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_COOKIE_INIT, args)?;
    let this = b.take_or_none(0);
    let cookiejar = match b.take(1) {
        Some(cj) if !cj.is_none() => cj,
        _ => {
            let cj_mod = interp.load_module("http.cookiejar")?;
            let cj_cls = attr(interp, &cj_mod, "CookieJar")?;
            call(interp, cj_cls, &[])?
        }
    };
    set_attr(interp, &this, "cookiejar", cookiejar)?;
    Ok(Value::none())
}

pub(super) fn cookie_http_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_COOKIE_REQ, args)?;
    let this = b.take_or_none(0);
    let request = b.take_or_none(1);
    let cj = attr(interp, &this, "cookiejar")?;
    method(
        interp,
        &cj,
        "add_cookie_header",
        std::slice::from_ref(&request),
    )?;
    Ok(request)
}

pub(super) fn cookie_http_response(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_COOKIE_RESP, args)?;
    let this = b.take_or_none(0);
    let request = b.take_or_none(1);
    let response = b.take_or_none(2);
    let cj = attr(interp, &this, "cookiejar")?;
    method(interp, &cj, "extract_cookies", &[response.clone(), request])?;
    Ok(response)
}

pub(super) fn unknown_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_UNKNOWN_OPEN, args)?;
    let _this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let scheme = attr(interp, &req, "type")?;
    let msg = percent_str(interp, "unknown url type: %s", scheme)?;
    Err(raise_global(interp, "URLError", &[msg]))
}

// ── FileHandler ──────────────────────────────────────────────────────────────

pub(super) fn safe_gethostbyname(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_SAFE_GHBN, args)?;
    let host = b.take_or_none(0);
    let gaierror = global_path(interp, &["socket", "gaierror"])?;
    try_except(
        interp,
        |interp| call_global(interp, &["socket", "gethostbyname"], &[host]),
        |_interp, exc| Ok(support::exc_is(exc, &gaierror)),
        |_interp, _exc| Ok(Value::none()),
    )
}

pub(super) fn file_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FILE_OPEN, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);

    let url = attr(interp, &req, "selector")?;
    let url_s = str_of(interp, &url)?;
    let s = url_s.as_str().unwrap_or_default();
    let host = attr(interp, &req, "host")?;

    if s.starts_with("//")
        && !s.starts_with("///")
        && truthy(interp, &host)?
        && !eq_str(interp, &host, "localhost")?
    {
        let names = method(interp, &this, "get_names", &[])?;
        if !contains(interp, &host, &names)? {
            return Err(raise_global(
                interp,
                "URLError",
                &[Value::string(
                    "file:// scheme is supported only on localhost",
                )],
            ));
        }
        Ok(Value::none())
    } else {
        method(interp, &this, "open_local_file", &[req])
    }
}

pub(super) fn file_get_names(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_FILE_GET_NAMES, args)?;
    let file_handler_cls = global(interp, "FileHandler")?;
    let names = attr(interp, &file_handler_cls, "names")?;
    if names.is_none() {
        let gaierror = global_path(interp, &["socket", "gaierror"])?;
        let computed = try_except(
            interp,
            |interp| {
                let lh = call_global(
                    interp,
                    &["socket", "gethostbyname_ex"],
                    &[Value::string("localhost")],
                )?;
                let lh_ips = getitem(interp, &lh, Value::int(2))?;
                let hostname = call_global(interp, &["socket", "gethostname"], &[])?;
                let hn = call_global(interp, &["socket", "gethostbyname_ex"], &[hostname])?;
                let hn_ips = getitem(interp, &hn, Value::int(2))?;
                let combined = binary(interp, &lh_ips, BinaryOp::Add, &hn_ips)?;
                call_builtin(interp, "tuple", &[combined])
            },
            |_interp, exc| Ok(support::exc_is(exc, &gaierror)),
            |interp, _exc| {
                let ip = call_global(
                    interp,
                    &["socket", "gethostbyname"],
                    &[Value::string("localhost")],
                )?;
                Ok(Value::tuple(vec![ip]))
            },
        )?;
        set_attr(interp, &file_handler_cls, "names", computed.clone())?;
        return Ok(computed);
    }
    Ok(names)
}

pub(super) fn file_open_local_file(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FILE_OPEN_LOCAL, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);

    let email_utils = interp.load_module("email.utils")?;
    let mimetypes = interp.load_module("mimetypes")?;

    let mut host = attr(interp, &req, "host")?;
    let filename = attr(interp, &req, "selector")?;
    let localfile = call_global(interp, &["url2pathname"], std::slice::from_ref(&filename))?;

    let opened = try_except(
        interp,
        |interp| {
            let stats = call_global(interp, &["os", "stat"], std::slice::from_ref(&localfile))?;
            let size = attr(interp, &stats, "st_size")?;
            let mtime = attr(interp, &stats, "st_mtime")?;
            let modified = method_kw(
                interp,
                &email_utils,
                "formatdate",
                &[mtime],
                &[("usegmt", Value::bool_(true))],
            )?;
            let guess = method(
                interp,
                &mimetypes,
                "guess_type",
                std::slice::from_ref(&filename),
            )?;
            let mtype = getitem(interp, &guess, Value::int(0))?;
            let mtype_val = if truthy(interp, &mtype)? {
                mtype
            } else {
                Value::string("text/plain")
            };
            let hdr_str = percent_str(
                interp,
                "Content-type: %s\nContent-length: %d\nLast-modified: %s\n",
                Value::tuple(vec![mtype_val, size, modified]),
            )?;
            let headers = call_global(interp, &["email", "message_from_string"], &[hdr_str])?;
            let mut port = Value::none();
            if truthy(interp, &host)? {
                let sp = call_global(interp, &["_splitport"], std::slice::from_ref(&host))?;
                let (h, p) = unpack2(interp, &sp)?;
                host = h;
                port = p;
            }
            let is_local = if falsy(interp, &host)? {
                true
            } else if falsy(interp, &port)? {
                let ip = call_global(
                    interp,
                    &["_safe_gethostbyname"],
                    std::slice::from_ref(&host),
                )?;
                let names = method(interp, &this, "get_names", &[])?;
                contains(interp, &ip, &names)?
            } else {
                false
            };
            if is_local {
                let origurl = if truthy(interp, &host)? {
                    let prefix = binary(interp, &Value::string("file://"), BinaryOp::Add, &host)?;
                    binary(interp, &prefix, BinaryOp::Add, &filename)?
                } else {
                    binary(interp, &Value::string("file://"), BinaryOp::Add, &filename)?
                };
                let fp = call_builtin(interp, "open", &[localfile, Value::string("rb")])?;
                let resp = call_global(interp, &["addinfourl"], &[fp, headers, origurl])?;
                return Ok(Some(resp));
            }
            Ok(None)
        },
        |_interp, exc| Ok(exc_is_builtin(exc, "OSError")),
        |interp, exc| Err(raise_global(interp, "URLError", std::slice::from_ref(exc))),
    )?;

    match opened {
        Some(resp) => Ok(resp),
        None => Err(raise_global(
            interp,
            "URLError",
            &[Value::string("file not on local host")],
        )),
    }
}

// ── FTPHandler, CacheFTPHandler, ftpwrapper ──────────────────────────────────

pub(super) fn ftp_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FTP_OPEN, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);

    let ftplib = interp.load_module("ftplib")?;
    let mimetypes = interp.load_module("mimetypes")?;

    let host = attr(interp, &req, "host")?;
    if falsy(interp, &host)? {
        return Err(raise_global(
            interp,
            "URLError",
            &[Value::string("ftp error: no host given")],
        ));
    }
    let sp = call_global(interp, &["_splitport"], &[host])?;
    let (host, port_val) = unpack2(interp, &sp)?;
    let port = if port_val.is_none() {
        attr(interp, &ftplib, "FTP_PORT")?
    } else {
        call_builtin(interp, "int", &[port_val])?
    };

    let su = call_global(interp, &["_splituser"], &[host])?;
    let (user_val, host) = unpack2(interp, &su)?;
    let (user_raw, passwd_raw) = if truthy(interp, &user_val)? {
        let spw = call_global(interp, &["_splitpasswd"], &[user_val])?;
        unpack2(interp, &spw)?
    } else {
        (user_val, Value::none())
    };
    let host = call_global(interp, &["unquote"], &[host])?;
    let user = if truthy(interp, &user_raw)? {
        user_raw
    } else {
        Value::string("")
    };
    let passwd = if truthy(interp, &passwd_raw)? {
        passwd_raw
    } else {
        Value::string("")
    };

    let host = try_except(
        interp,
        |interp| call_global(interp, &["socket", "gethostbyname"], &[host]),
        |_interp, exc| Ok(exc_is_builtin(exc, "OSError")),
        |interp, exc| Err(raise_global(interp, "URLError", std::slice::from_ref(exc))),
    )?;

    let selector = attr(interp, &req, "selector")?;
    let sa = call_global(interp, &["_splitattr"], &[selector])?;
    let (path, attrs) = unpack2(interp, &sa)?;
    let raw_dirs = method(interp, &path, "split", &[Value::string("/")])?;
    let mut dirs_vec: Vec<Value> = Vec::new();
    for d in interp.collect_iterable(&raw_dirs)? {
        dirs_vec.push(call_global(interp, &["unquote"], &[d])?);
    }
    let file = dirs_vec.pop().unwrap_or_else(|| Value::string(""));
    if let Some(first) = dirs_vec.first()
        && falsy(interp, first)?
    {
        dirs_vec.remove(0);
    }
    let dirs = Value::list(dirs_vec);

    let all_errors = attr(interp, &ftplib, "all_errors")?;
    try_except(
        interp,
        |interp| {
            let timeout = attr(interp, &req, "timeout")?;
            let fw = method(
                interp,
                &this,
                "connect_ftp",
                &[user, passwd, host, port, dirs, timeout],
            )?;
            let mut xfer_type = if truthy(interp, &file)? {
                Value::string("I")
            } else {
                Value::string("D")
            };
            for attr_item in interp.collect_iterable(&attrs)? {
                let sv = call_global(interp, &["_splitvalue"], &[attr_item])?;
                let (k, v) = unpack2(interp, &sv)?;
                let low = method(interp, &k, "lower", &[])?;
                if eq_str(interp, &low, "type")?
                    && let Some(vs) = v.as_str()
                    && matches!(vs, "a" | "A" | "i" | "I" | "d" | "D")
                {
                    xfer_type = Value::string(vs.to_ascii_uppercase());
                }
            }
            let retr = method(interp, &fw, "retrfile", &[file, xfer_type])?;
            let (fp, retrlen) = unpack2(interp, &retr)?;
            let mut hdr_buf = String::new();
            let full_url = attr(interp, &req, "full_url")?;
            let guess = method(
                interp,
                &mimetypes,
                "guess_type",
                std::slice::from_ref(&full_url),
            )?;
            let mtype = getitem(interp, &guess, Value::int(0))?;
            if truthy(interp, &mtype)? {
                let mt = str_of(interp, &mtype)?;
                hdr_buf.push_str(&format!(
                    "Content-type: {}\n",
                    mt.as_str().unwrap_or_default()
                ));
            }
            if !retrlen.is_none() && compare(interp, &retrlen, BinaryOp::Ge, &Value::int(0))? {
                let rl = str_of(interp, &retrlen)?;
                hdr_buf.push_str(&format!(
                    "Content-length: {}\n",
                    rl.as_str().unwrap_or_default()
                ));
            }
            let headers = call_global(
                interp,
                &["email", "message_from_string"],
                &[Value::string(hdr_buf)],
            )?;
            call_global(interp, &["addinfourl"], &[fp, headers, full_url])
        },
        |interp, exc| exc_is_any(interp, exc, &all_errors),
        |interp, exc| {
            let err = raise_global(interp, "URLError", std::slice::from_ref(exc));
            Err(raise_from(interp, err, exc))
        },
    )
}

pub(super) fn ftp_connect(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FTP_CONNECT, args)?;
    let _this = b.take_or_none(0);
    let user = b.take_or_none(1);
    let passwd = b.take_or_none(2);
    let host = b.take_or_none(3);
    let port = b.take_or_none(4);
    let dirs = b.take_or_none(5);
    let timeout = b.take_or_none(6);

    call_global_kw(
        interp,
        &["ftpwrapper"],
        &[user, passwd, host, port, dirs, timeout],
        &[("persistent", Value::bool_(false))],
    )
}

pub(super) fn cache_ftp_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CACHE_FTP_INIT, args)?;
    let this = b.take_or_none(0);
    set_attr(interp, &this, "cache", Value::dict(PyDict::default()))?;
    set_attr(interp, &this, "timeout", Value::dict(PyDict::default()))?;
    set_attr(interp, &this, "soonest", Value::int(0))?;
    set_attr(interp, &this, "delay", Value::int(60))?;
    set_attr(interp, &this, "max_conns", Value::int(16))?;
    Ok(Value::none())
}

pub(super) fn cache_ftp_set_timeout(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_CACHE_FTP_SET_TIMEOUT, args)?;
    let this = b.take_or_none(0);
    let t = b.take_or_none(1);
    set_attr(interp, &this, "delay", t)?;
    Ok(Value::none())
}

pub(super) fn cache_ftp_set_max_conns(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_CACHE_FTP_SET_MAX, args)?;
    let this = b.take_or_none(0);
    let m = b.take_or_none(1);
    set_attr(interp, &this, "max_conns", m)?;
    Ok(Value::none())
}

pub(super) fn cache_ftp_connect(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FTP_CONNECT, args)?;
    let this = b.take_or_none(0);
    let user = b.take_or_none(1);
    let passwd = b.take_or_none(2);
    let host = b.take_or_none(3);
    let port = b.take_or_none(4);
    let dirs = b.take_or_none(5);
    let timeout = b.take_or_none(6);

    let joined = method(
        interp,
        &Value::string("/"),
        "join",
        std::slice::from_ref(&dirs),
    )?;
    let key = Value::tuple(vec![
        user.clone(),
        host.clone(),
        port.clone(),
        joined,
        timeout.clone(),
    ]);
    let cache = attr(interp, &this, "cache")?;
    let timeout_map = attr(interp, &this, "timeout")?;
    let now = call_global(interp, &["time", "time"], &[])?;
    let delay = attr(interp, &this, "delay")?;
    let expire = binary(interp, &now, BinaryOp::Add, &delay)?;

    if !contains(interp, &key, &cache)? {
        let fw = call_global(
            interp,
            &["ftpwrapper"],
            &[user, passwd, host, port, dirs, timeout],
        )?;
        setitem(interp, &cache, key.clone(), fw)?;
    }
    setitem(interp, &timeout_map, key.clone(), expire)?;
    method(interp, &this, "check_cache", &[])?;
    getitem(interp, &cache, key)
}

pub(super) fn cache_ftp_check_cache(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_CACHE_FTP_CHECK, args)?;
    let this = b.take_or_none(0);

    let t = call_global(interp, &["time", "time"], &[])?;
    let soonest = attr(interp, &this, "soonest")?;
    let cache = attr(interp, &this, "cache")?;
    let timeout_map = attr(interp, &this, "timeout")?;

    if compare(interp, &soonest, BinaryOp::Le, &t)? {
        let items_view = method(interp, &timeout_map, "items", &[])?;
        let items = call_builtin(interp, "list", &[items_view])?;
        for pair in interp.collect_iterable(&items)? {
            let (k, v) = unpack2(interp, &pair)?;
            if compare(interp, &v, BinaryOp::Lt, &t)? {
                let conn = getitem(interp, &cache, k.clone())?;
                method(interp, &conn, "close", &[])?;
                delitem(interp, &cache, k.clone())?;
                delitem(interp, &timeout_map, k)?;
            }
        }
    }
    let vals = method(interp, &timeout_map, "values", &[])?;
    let vals_list = call_builtin(interp, "list", &[vals])?;
    let new_soonest = call_builtin(interp, "min", &[vals_list])?;
    set_attr(interp, &this, "soonest", new_soonest.clone())?;

    let max_conns = attr(interp, &this, "max_conns")?;
    let cur_len = Value::int(len_of(interp, &cache)?);
    if compare(interp, &cur_len, BinaryOp::Eq, &max_conns)? {
        let items_view = method(interp, &timeout_map, "items", &[])?;
        let items = call_builtin(interp, "list", &[items_view])?;
        for pair in interp.collect_iterable(&items)? {
            let (k, v) = unpack2(interp, &pair)?;
            if compare(interp, &v, BinaryOp::Eq, &new_soonest)? {
                delitem(interp, &cache, k.clone())?;
                delitem(interp, &timeout_map, k)?;
                break;
            }
        }
        let vals2 = method(interp, &timeout_map, "values", &[])?;
        let vals2_list = call_builtin(interp, "list", &[vals2])?;
        let s2 = call_builtin(interp, "min", &[vals2_list])?;
        set_attr(interp, &this, "soonest", s2)?;
    }
    Ok(Value::none())
}

pub(super) fn cache_ftp_clear_cache(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_CACHE_FTP_CLEAR, args)?;
    let this = b.take_or_none(0);
    let cache = attr(interp, &this, "cache")?;
    let timeout_map = attr(interp, &this, "timeout")?;
    let vals = method(interp, &cache, "values", &[])?;
    for conn in interp.collect_iterable(&vals)? {
        method(interp, &conn, "close", &[])?;
    }
    method(interp, &cache, "clear", &[])?;
    method(interp, &timeout_map, "clear", &[])?;
    Ok(Value::none())
}

// ── ftpwrapper ───────────────────────────────────────────────────────────────

pub(super) fn ftpwrapper_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FTPWRAPPER_INIT, args)?;
    let this = b.take_or_none(0);
    let user = b.take_or_none(1);
    let passwd = b.take_or_none(2);
    let host = b.take_or_none(3);
    let port = b.take_or_none(4);
    let dirs = b.take_or_none(5);
    let timeout = b.take_or_none(6);
    let persistent = b.take_or(7, || Value::bool_(true));

    set_attr(interp, &this, "user", user)?;
    set_attr(interp, &this, "passwd", passwd)?;
    set_attr(interp, &this, "host", host)?;
    set_attr(interp, &this, "port", port)?;
    set_attr(interp, &this, "dirs", dirs)?;
    set_attr(interp, &this, "timeout", timeout)?;
    set_attr(interp, &this, "refcount", Value::int(0))?;
    set_attr(interp, &this, "keepalive", persistent)?;

    on_error(
        interp,
        |interp| method(interp, &this, "init", &[]),
        |interp| {
            method(interp, &this, "close", &[])?;
            Ok(())
        },
    )?;
    Ok(Value::none())
}

pub(super) fn ftpwrapper_do_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FTPWRAPPER_SELF, args)?;
    let this = b.take_or_none(0);
    let ftplib = interp.load_module("ftplib")?;
    set_attr(interp, &this, "busy", Value::int(0))?;
    let ftp_cls = attr(interp, &ftplib, "FTP")?;
    let ftp = call(interp, ftp_cls, &[])?;
    set_attr(interp, &this, "ftp", ftp.clone())?;
    let host = attr(interp, &this, "host")?;
    let port = attr(interp, &this, "port")?;
    let timeout = attr(interp, &this, "timeout")?;
    method(interp, &ftp, "connect", &[host, port, timeout])?;
    let user = attr(interp, &this, "user")?;
    let passwd = attr(interp, &this, "passwd")?;
    method(interp, &ftp, "login", &[user, passwd])?;
    let dirs = attr(interp, &this, "dirs")?;
    let target = method(interp, &Value::string("/"), "join", &[dirs])?;
    method(interp, &ftp, "cwd", &[target])?;
    Ok(Value::none())
}

pub(super) fn ftpwrapper_retrfile(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FTPWRAPPER_RETRFILE, args)?;
    let this = b.take_or_none(0);
    let file = b.take_or_none(1);
    let xtype = b.take_or_none(2);

    let ftplib = interp.load_module("ftplib")?;
    let all_errors = attr(interp, &ftplib, "all_errors")?;
    let error_perm = attr(interp, &ftplib, "error_perm")?;

    method(interp, &this, "endtransfer", &[])?;
    let (cmd_str, isdir) = if eq_str(interp, &xtype, "d")? || eq_str(interp, &xtype, "D")? {
        ("TYPE A".to_string(), true)
    } else {
        let ts = str_of(interp, &xtype)?;
        (format!("TYPE {}", ts.as_str().unwrap_or_default()), false)
    };
    let cmd = Value::string(cmd_str);

    try_except(
        interp,
        |interp| {
            let ftp = attr(interp, &this, "ftp")?;
            method(interp, &ftp, "voidcmd", std::slice::from_ref(&cmd))
        },
        |interp, exc| exc_is_any(interp, exc, &all_errors),
        |interp, _exc| {
            method(interp, &this, "init", &[])?;
            let ftp = attr(interp, &this, "ftp")?;
            method(interp, &ftp, "voidcmd", std::slice::from_ref(&cmd))
        },
    )?;

    let mut conn = Value::none();
    let mut retrlen = Value::none();
    if truthy(interp, &file)? && !isdir {
        let fs = str_of(interp, &file)?;
        let retr_cmd = Value::string(format!("RETR {}", fs.as_str().unwrap_or_default()));
        let res = try_except(
            interp,
            |interp| {
                let ftp = attr(interp, &this, "ftp")?;
                let pair = method(interp, &ftp, "ntransfercmd", &[retr_cmd])?;
                Ok(Some(pair))
            },
            |_interp, exc| Ok(support::exc_is(exc, &error_perm)),
            |interp, exc| {
                let rs = str_of(interp, exc)?;
                if !rs.as_str().unwrap_or_default().starts_with("550") {
                    let msg = format!("ftp error: {}", rs.as_str().unwrap_or_default());
                    let err = raise_global(interp, "URLError", &[Value::string(msg)]);
                    return Err(raise_from(interp, err, exc));
                }
                Ok(None)
            },
        )?;
        if let Some(pair) = res {
            let (c, l) = unpack2(interp, &pair)?;
            conn = c;
            retrlen = l;
        }
    }

    if falsy(interp, &conn)? {
        let ftp = attr(interp, &this, "ftp")?;
        method(interp, &ftp, "voidcmd", &[Value::string("TYPE A")])?;
        let list_cmd = if truthy(interp, &file)? {
            let pwd = method(interp, &ftp, "pwd", &[])?;
            try_finally(
                interp,
                |interp| {
                    try_except(
                        interp,
                        |interp| method(interp, &ftp, "cwd", std::slice::from_ref(&file)),
                        |_interp, exc| Ok(support::exc_is(exc, &error_perm)),
                        |interp, exc| {
                            let r = repr_of(interp, exc)?;
                            let err = raise_global(
                                interp,
                                "URLError",
                                &[Value::string(format!("ftp error: {r}"))],
                            );
                            Err(raise_from(interp, err, exc))
                        },
                    )
                },
                |interp| {
                    method(interp, &ftp, "cwd", &[pwd])?;
                    Ok(())
                },
            )?;
            let fs = str_of(interp, &file)?;
            Value::string(format!("LIST {}", fs.as_str().unwrap_or_default()))
        } else {
            Value::string("LIST")
        };
        let pair = method(interp, &ftp, "ntransfercmd", &[list_cmd])?;
        let (c, l) = unpack2(interp, &pair)?;
        conn = c;
        retrlen = l;
    }

    set_attr(interp, &this, "busy", Value::int(1))?;
    let mf = method(interp, &conn, "makefile", &[Value::string("rb")])?;
    let file_close = attr(interp, &this, "file_close")?;
    let ftpobj = call_global(interp, &["addclosehook"], &[mf, file_close])?;
    let refcount = attr(interp, &this, "refcount")?;
    let next_rc = binary(interp, &refcount, BinaryOp::Add, &Value::int(1))?;
    set_attr(interp, &this, "refcount", next_rc)?;
    method(interp, &conn, "close", &[])?;
    Ok(Value::tuple(vec![ftpobj, retrlen]))
}

pub(super) fn ftpwrapper_endtransfer(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FTPWRAPPER_SELF, args)?;
    let this = b.take_or_none(0);
    let busy = attr(interp, &this, "busy")?;
    if falsy(interp, &busy)? {
        return Ok(Value::none());
    }
    set_attr(interp, &this, "busy", Value::int(0))?;
    let errs = call_global(interp, &["ftperrors"], &[])?;
    try_except(
        interp,
        |interp| {
            let ftp = attr(interp, &this, "ftp")?;
            method(interp, &ftp, "voidresp", &[])
        },
        |interp, exc| exc_is_any(interp, exc, &errs),
        |_interp, _exc| Ok(Value::none()),
    )?;
    Ok(Value::none())
}

pub(super) fn ftpwrapper_close(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FTPWRAPPER_SELF, args)?;
    let this = b.take_or_none(0);
    set_attr(interp, &this, "keepalive", Value::bool_(false))?;
    let rc = attr(interp, &this, "refcount")?;
    if compare(interp, &rc, BinaryOp::Le, &Value::int(0))? {
        method(interp, &this, "real_close", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn ftpwrapper_file_close(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FTPWRAPPER_SELF, args)?;
    let this = b.take_or_none(0);
    method(interp, &this, "endtransfer", &[])?;
    let rc = attr(interp, &this, "refcount")?;
    let next = binary(interp, &rc, BinaryOp::Sub, &Value::int(1))?;
    set_attr(interp, &this, "refcount", next.clone())?;
    let keepalive = attr(interp, &this, "keepalive")?;
    if compare(interp, &next, BinaryOp::Le, &Value::int(0))? && falsy(interp, &keepalive)? {
        method(interp, &this, "real_close", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn ftpwrapper_real_close(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FTPWRAPPER_SELF, args)?;
    let this = b.take_or_none(0);
    method(interp, &this, "endtransfer", &[])?;
    let errs = call_global(interp, &["ftperrors"], &[])?;
    try_except(
        interp,
        |interp| {
            let ftp = attr(interp, &this, "ftp")?;
            method(interp, &ftp, "close", &[])
        },
        |interp, exc| exc_is_any(interp, exc, &errs),
        |_interp, _exc| Ok(Value::none()),
    )?;
    Ok(Value::none())
}

// ── DataHandler ──────────────────────────────────────────────────────────────

pub(super) fn data_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DATA_OPEN, args)?;
    let _this = b.take_or_none(0);
    let req = b.take_or_none(1);

    let url = attr(interp, &req, "full_url")?;
    let s1 = method(interp, &url, "split", &[Value::string(":"), Value::int(1)])?;
    let (_scheme, rest) = unpack2(interp, &s1)?;
    let s2 = method(interp, &rest, "split", &[Value::string(","), Value::int(1)])?;
    let (mut mediatype, data_str) = unpack2(interp, &s2)?;

    let mut data = call_global(interp, &["unquote_to_bytes"], &[data_str])?;
    let ends_b64 = method(interp, &mediatype, "endswith", &[Value::string(";base64")])?;
    if truthy(interp, &ends_b64)? {
        data = call_global(interp, &["base64", "decodebytes"], &[data])?;
        let mt_s = str_of(interp, &mediatype)?;
        let raw = mt_s.as_str().unwrap_or_default();
        mediatype = Value::string(&raw[..raw.len().saturating_sub(7)]);
    }

    if falsy(interp, &mediatype)? {
        mediatype = Value::string("text/plain;charset=US-ASCII");
    }

    let data_len = len_of(interp, &data)?;
    let hdr_str = percent_str(
        interp,
        "Content-type: %s\nContent-length: %d\n",
        Value::tuple(vec![mediatype, Value::int(data_len)]),
    )?;
    let headers = call_global(interp, &["email", "message_from_string"], &[hdr_str])?;
    let bio = call_global(interp, &["io", "BytesIO"], &[data])?;
    call_global(interp, &["addinfourl"], &[bio, headers, url])
}
