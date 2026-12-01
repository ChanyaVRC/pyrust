//! Legacy `URLopener` / `FancyURLopener`, host utilities (`localhost`,
//! `thishost`, `ftperrors`, `noheaders`), `pathname2url` / `url2pathname`,
//! and proxy discovery / bypass helpers for `urllib.request`.

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::support::{
    self, attr, binary, builtin, call, call_builtin, call_expanded, call_global, call_global_kw,
    compare, contains, delitem, eq_str, exc_is, exc_is_any, exc_is_builtin, falsy, getitem, global,
    global_path, hasattr, is_str, len_of, method, method_kw, os_error, percent_str, raise_from,
    raise_global, set_attr, setitem, sig, str_of, truthy, try_except, try_finally, type_error,
    unpack2, value_error,
};

fn split_call(interp: &mut Interpreter, name: &str, arg: Value) -> Result<(Value, Value)> {
    let pair = call_global(interp, &[name], &[arg])?;
    unpack2(interp, &pair)
}

// ── Signatures ───────────────────────────────────────────────────────────────

const SIG_URLOPENER_INIT: Sig = Sig {
    qualname: "URLopener.__init__",
    params: &["self", "proxies"],
    defaults: 1,
    kwonly: &[],
    var_kw: true,
};
const SIG_URLOPENER_SELF: Sig = sig("URLopener", &["self"], 0);
const SIG_URLOPENER_OPEN: Sig = sig("URLopener.open", &["self", "fullurl", "data"], 1);
const SIG_URLOPENER_OPEN_UNKNOWN: Sig =
    sig("URLopener.open_unknown", &["self", "fullurl", "data"], 1);
const SIG_URLOPENER_OPEN_UNKNOWN_PROXY: Sig = sig(
    "URLopener.open_unknown_proxy",
    &["self", "proxy", "fullurl", "data"],
    1,
);
const SIG_URLOPENER_RETRIEVE: Sig = sig(
    "URLopener.retrieve",
    &["self", "url", "filename", "reporthook", "data"],
    3,
);
const SIG_URLOPENER_OPEN_GENERIC_HTTP: Sig = sig(
    "URLopener._open_generic_http",
    &["self", "connection_factory", "url", "data"],
    0,
);
const SIG_URLOPENER_OPEN_HTTP: Sig = sig("URLopener.open_http", &["self", "url", "data"], 1);
const SIG_URLOPENER_HTTP_ERROR: Sig = sig(
    "URLopener.http_error",
    &["self", "url", "fp", "errcode", "errmsg", "headers", "data"],
    1,
);
const SIG_URLOPENER_HTTP_ERROR_DEFAULT: Sig = sig(
    "URLopener.http_error_default",
    &["self", "url", "fp", "errcode", "errmsg", "headers"],
    0,
);
const SIG_URLOPENER_HTTPS_CONN: Sig = sig("URLopener._https_connection", &["self", "host"], 0);
const SIG_URLOPENER_OPEN_URL: Sig = sig("URLopener.open_file", &["self", "url"], 0);
const SIG_URLOPENER_OPEN_DATA: Sig = sig("URLopener.open_data", &["self", "url", "data"], 1);

const SIG_FANCY_30X: Sig = sig(
    "FancyURLopener.http_error_302",
    &["self", "url", "fp", "errcode", "errmsg", "headers", "data"],
    1,
);
const SIG_FANCY_REDIRECT: Sig = sig(
    "FancyURLopener.redirect_internal",
    &["self", "url", "fp", "errcode", "errmsg", "headers", "data"],
    0,
);
const SIG_FANCY_40X: Sig = sig(
    "FancyURLopener.http_error_401",
    &[
        "self", "url", "fp", "errcode", "errmsg", "headers", "data", "retry",
    ],
    2,
);
const SIG_FANCY_RETRY_AUTH: Sig = sig(
    "FancyURLopener.retry_http_basic_auth",
    &["self", "url", "realm", "data"],
    1,
);
const SIG_FANCY_GET_UP: Sig = sig(
    "FancyURLopener.get_user_passwd",
    &["self", "host", "realm", "clear_cache"],
    1,
);
const SIG_FANCY_PROMPT: Sig = sig(
    "FancyURLopener.prompt_user_passwd",
    &["self", "host", "realm"],
    0,
);

const SIG_NOARGS: Sig = sig("helper", &[], 0);
#[cfg(not(windows))]
const SIG_URL2PATHNAME: Sig = sig("url2pathname", &["pathname"], 0);
#[cfg(not(windows))]
const SIG_PATHNAME2URL: Sig = sig("pathname2url", &["pathname"], 0);
const SIG_PROXY_BYPASS_ENV: Sig = sig("proxy_bypass_environment", &["host", "proxies"], 1);
const SIG_PROXY_BYPASS_MAC: Sig = sig(
    "_proxy_bypass_macosx_sysconf",
    &["host", "proxy_settings"],
    0,
);
const SIG_PROXY_BYPASS_WIN: Sig = sig("_proxy_bypass_winreg_override", &["host", "override"], 0);
#[cfg(windows)]
const SIG_HOST_ONLY: Sig = sig("proxy_bypass", &["host"], 0);

// ── URLopener ────────────────────────────────────────────────────────────────

pub(super) fn urlopener_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_INIT, args)?;
    let this = b.take_or_none(0);
    let proxies_arg = b.take(1);
    let x509 = Value::dict(PyDict::default());
    for (k, v) in b.var_kw {
        setitem(interp, &x509, Value::string(k), v)?;
    }

    let cls = attr(interp, &this, "__class__")?;
    let cls_name = attr(interp, &cls, "__name__")?;
    let cls_name_s = str_of(interp, &cls_name)?;
    let warn_msg = format!(
        "{} style of invoking requests is deprecated. Use newer urlopen functions/methods",
        cls_name_s.as_str().unwrap_or_default()
    );
    let dep_warn = builtin(interp, "DeprecationWarning")?;
    call_global_kw(
        interp,
        &["warnings", "warn"],
        &[Value::string(warn_msg), dep_warn],
        &[("stacklevel", Value::int(3))],
    )?;

    let proxies = match proxies_arg {
        Some(p) if !p.is_none() => p,
        _ => call_global(interp, &["getproxies"], &[])?,
    };
    if !hasattr(interp, &proxies, "keys")? {
        return Err(PyError::named(
            "AssertionError",
            "proxies must be a mapping".to_string(),
        ));
    }
    set_attr(interp, &this, "proxies", proxies)?;
    let key_file = method(interp, &x509, "get", &[Value::string("key_file")])?;
    let cert_file = method(interp, &x509, "get", &[Value::string("cert_file")])?;
    set_attr(interp, &this, "key_file", key_file)?;
    set_attr(interp, &this, "cert_file", cert_file)?;
    let version = attr(interp, &this, "version")?;
    let addheaders = Value::list(vec![
        Value::tuple(vec![Value::string("User-Agent"), version]),
        Value::tuple(vec![Value::string("Accept"), Value::string("*/*")]),
    ]);
    set_attr(interp, &this, "addheaders", addheaders)?;
    set_attr(
        interp,
        &this,
        "_URLopener__tempfiles",
        Value::list(Vec::new()),
    )?;
    let unlink = global_path(interp, &["os", "unlink"])?;
    set_attr(interp, &this, "_URLopener__unlink", unlink)?;
    set_attr(interp, &this, "tempcache", Value::none())?;
    let ftpcache = global(interp, "ftpcache")?;
    set_attr(interp, &this, "ftpcache", ftpcache)?;
    Ok(Value::none())
}

pub(super) fn urlopener_del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_SELF, args)?;
    let this = b.take_or_none(0);
    method(interp, &this, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn urlopener_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_SELF, args)?;
    let this = b.take_or_none(0);
    method(interp, &this, "cleanup", &[])?;
    Ok(Value::none())
}

pub(super) fn urlopener_cleanup(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_SELF, args)?;
    let this = b.take_or_none(0);
    let tempfiles = attr(interp, &this, "_URLopener__tempfiles")?;
    if truthy(interp, &tempfiles)? {
        let unlink = attr(interp, &this, "_URLopener__unlink")?;
        for f in interp.collect_iterable(&tempfiles)? {
            let _ = try_except(
                interp,
                |interp| call(interp, unlink.clone(), std::slice::from_ref(&f)),
                |_interp, exc| Ok(exc_is_builtin(exc, "OSError")),
                |_interp, _exc| Ok(Value::none()),
            )?;
        }
        method(interp, &tempfiles, "clear", &[])?;
    }
    let tempcache = attr(interp, &this, "tempcache")?;
    if truthy(interp, &tempcache)? {
        method(interp, &tempcache, "clear", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn urlopener_addheader(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    for arg in args {
        if let Some(name) = &arg.name {
            return Err(type_error(format!(
                "URLopener.addheader() got an unexpected keyword argument '{name}'"
            )));
        }
    }
    if args.is_empty() {
        return Err(type_error(
            "URLopener.addheader() missing 1 required positional argument: 'self'".to_string(),
        ));
    }
    let this = &args[0].value;
    let rest: Vec<Value> = args[1..].iter().map(|a| a.value.clone()).collect();
    let addheaders = attr(interp, this, "addheaders")?;
    method(interp, &addheaders, "append", &[Value::tuple(rest)])?;
    Ok(Value::none())
}

pub(super) fn urlopener_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN, args)?;
    let this = b.take_or_none(0);
    let mut fullurl = b.take_or_none(1);
    let data = b.take_or_none(2);

    fullurl = call_global(interp, &["_to_bytes"], &[fullurl])?;
    fullurl = call_global(interp, &["unwrap"], &[fullurl])?;
    fullurl = call_global_kw(
        interp,
        &["quote"],
        &[fullurl],
        &[("safe", Value::string("%/:=&?~#+!$,;'@()*[]|"))],
    )?;

    let tempcache = attr(interp, &this, "tempcache")?;
    if truthy(interp, &tempcache)? && contains(interp, &fullurl, &tempcache)? {
        let entry = getitem(interp, &tempcache, fullurl.clone())?;
        let (filename, headers) = unpack2(interp, &entry)?;
        let fp = call_builtin(interp, "open", &[filename, Value::string("rb")])?;
        return call_global(interp, &["addinfourl"], &[fp, headers, fullurl]);
    }

    let st = call_global(interp, &["_splittype"], std::slice::from_ref(&fullurl))?;
    let (mut urltype, mut url) = unpack2(interp, &st)?;
    if falsy(interp, &urltype)? {
        urltype = Value::string("file");
    }

    let proxies = attr(interp, &this, "proxies")?;
    let proxy = if contains(interp, &urltype, &proxies)? {
        let p = getitem(interp, &proxies, urltype.clone())?;
        let pst = call_global(interp, &["_splittype"], std::slice::from_ref(&p))?;
        let (pt, proxyhost) = unpack2(interp, &pst)?;
        urltype = pt;
        let psh = call_global(interp, &["_splithost"], &[proxyhost])?;
        let (host, _selector) = unpack2(interp, &psh)?;
        url = Value::tuple(vec![host, fullurl.clone()]);
        p
    } else {
        Value::none()
    };

    let ut_s = str_of(interp, &urltype)?;
    let name = format!("open_{}", ut_s.as_str().unwrap_or_default()).replace('-', "_");
    set_attr(interp, &this, "type", urltype)?;

    if !hasattr(interp, &this, &name)? || name == "open_local_file" {
        return if truthy(interp, &proxy)? {
            method(interp, &this, "open_unknown_proxy", &[proxy, fullurl, data])
        } else {
            method(interp, &this, "open_unknown", &[fullurl, data])
        };
    }

    let http_err = global(interp, "HTTPError")?;
    let url_err = global(interp, "URLError")?;
    try_except(
        interp,
        |interp| {
            let fn_val = attr(interp, &this, &name)?;
            if data.is_none() {
                call(interp, fn_val, &[url])
            } else {
                call(interp, fn_val, &[url, data])
            }
        },
        |_interp, exc| {
            Ok(!exc_is(exc, &http_err) && !exc_is(exc, &url_err) && exc_is_builtin(exc, "OSError"))
        },
        |interp, exc| {
            let err = os_error(&[Value::string("socket error"), exc.clone()], interp);
            Err(raise_from(interp, err, exc))
        },
    )
}

pub(super) fn urlopener_open_unknown(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_UNKNOWN, args)?;
    let _this = b.take_or_none(0);
    let fullurl = b.take_or_none(1);
    let st = call_global(interp, &["_splittype"], &[fullurl])?;
    let (scheme, _) = unpack2(interp, &st)?;
    Err(os_error(
        &[
            Value::string("url error"),
            Value::string("unknown url type"),
            scheme,
        ],
        interp,
    ))
}

pub(super) fn urlopener_open_unknown_proxy(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_UNKNOWN_PROXY, args)?;
    let _this = b.take_or_none(0);
    let proxy = b.take_or_none(1);
    let fullurl = b.take_or_none(2);
    let st = call_global(interp, &["_splittype"], &[fullurl])?;
    let (scheme, _) = unpack2(interp, &st)?;
    let msg = percent_str(interp, "invalid proxy for %s", scheme)?;
    Err(os_error(&[Value::string("url error"), msg, proxy], interp))
}

pub(super) fn urlopener_retrieve(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_RETRIEVE, args)?;
    let this = b.take_or_none(0);
    let mut url = b.take_or_none(1);
    let mut filename = b.take_or_none(2);
    let reporthook = b.take_or_none(3);
    let data = b.take_or_none(4);

    url = call_global(interp, &["_to_bytes"], &[url])?;
    url = call_global(interp, &["unwrap"], &[url])?;

    let tempcache = attr(interp, &this, "tempcache")?;
    if truthy(interp, &tempcache)? && contains(interp, &url, &tempcache)? {
        return getitem(interp, &tempcache, url);
    }

    let st = call_global(interp, &["_splittype"], std::slice::from_ref(&url))?;
    let (scheme, url1) = unpack2(interp, &st)?;
    if filename.is_none() && (falsy(interp, &scheme)? || eq_str(interp, &scheme, "file")?) {
        let local_res = try_except(
            interp,
            |interp| {
                let fp = method(
                    interp,
                    &this,
                    "open_local_file",
                    std::slice::from_ref(&url1),
                )?;
                let hdrs = method(interp, &fp, "info", &[])?;
                method(interp, &fp, "close", &[])?;
                let sh = call_global(interp, &["_splithost"], std::slice::from_ref(&url1))?;
                let (_, path) = unpack2(interp, &sh)?;
                let local_path = call_global(interp, &["url2pathname"], &[path])?;
                Ok(Some(Value::tuple(vec![local_path, hdrs])))
            },
            |_interp, exc| Ok(exc_is_builtin(exc, "OSError")),
            |_interp, _exc| Ok(None),
        )?;
        if let Some(res) = local_res {
            return Ok(res);
        }
    }

    let fp = method(interp, &this, "open", &[url.clone(), data])?;
    let mut size: i64 = -1;
    let mut read_bytes: i64 = 0;

    let result = try_finally(
        interp,
        |interp| {
            let headers = method(interp, &fp, "info", &[])?;
            let tfp = if truthy(interp, &filename)? {
                call_builtin(interp, "open", &[filename.clone(), Value::string("wb")])?
            } else {
                let (_, p1) = split_call(interp, "_splittype", url.clone())?;
                let p1 = if truthy(interp, &p1)? {
                    p1
                } else {
                    Value::string("")
                };
                let (_, p2) = split_call(interp, "_splithost", p1)?;
                let p2 = if truthy(interp, &p2)? {
                    p2
                } else {
                    Value::string("")
                };
                let (p3, _) = split_call(interp, "_splitquery", p2)?;
                let p3 = if truthy(interp, &p3)? {
                    p3
                } else {
                    Value::string("")
                };
                let (p4, _) = split_call(interp, "_splitattr", p3)?;
                let ext_pair = call_global(interp, &["os", "path", "splitext"], &[p4])?;
                let (_, suffix) = unpack2(interp, &ext_pair)?;
                let mk = call_global(interp, &["tempfile", "mkstemp"], &[suffix])?;
                let (fd, fname) = unpack2(interp, &mk)?;
                filename = fname;
                let tempfiles = attr(interp, &this, "_URLopener__tempfiles")?;
                method(
                    interp,
                    &tempfiles,
                    "append",
                    std::slice::from_ref(&filename),
                )?;
                call_global(interp, &["os", "fdopen"], &[fd, Value::string("wb")])?
            };

            let result = Value::tuple(vec![filename.clone(), headers.clone()]);
            try_finally(
                interp,
                |interp| {
                    let tempcache = attr(interp, &this, "tempcache")?;
                    if !tempcache.is_none() {
                        setitem(interp, &tempcache, url.clone(), result.clone())?;
                    }
                    let bs: i64 = 1024 * 8;
                    let mut blocknum: i64 = 0;
                    if contains(interp, &Value::string("content-length"), &headers)? {
                        let cl = getitem(interp, &headers, Value::string("Content-Length"))?;
                        let cl_int = call_builtin(interp, "int", &[cl])?;
                        if let ValueKind::Int(n) = cl_int.kind() {
                            size = n;
                        }
                    }
                    if truthy(interp, &reporthook)? {
                        call(
                            interp,
                            reporthook.clone(),
                            &[Value::int(blocknum), Value::int(bs), Value::int(size)],
                        )?;
                    }
                    loop {
                        let block = method(interp, &fp, "read", &[Value::int(bs)])?;
                        if falsy(interp, &block)? {
                            break;
                        }
                        read_bytes += len_of(interp, &block)?;
                        method(interp, &tfp, "write", &[block])?;
                        blocknum += 1;
                        if truthy(interp, &reporthook)? {
                            call(
                                interp,
                                reporthook.clone(),
                                &[Value::int(blocknum), Value::int(bs), Value::int(size)],
                            )?;
                        }
                    }
                    Ok(result)
                },
                |interp| {
                    method(interp, &tfp, "close", &[])?;
                    Ok(())
                },
            )
        },
        |interp| {
            method(interp, &fp, "close", &[])?;
            Ok(())
        },
    )?;

    if size >= 0 && read_bytes < size {
        let msg = format!("retrieval incomplete: got only {read_bytes} out of {size} bytes");
        return Err(raise_global(
            interp,
            "ContentTooShortError",
            &[Value::string(msg), result],
        ));
    }
    Ok(result)
}

pub(super) fn urlopener_open_generic_http(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_GENERIC_HTTP, args)?;
    let this = b.take_or_none(0);
    let connection_factory = b.take_or_none(1);
    let mut url = b.take_or_none(2);
    let data = b.take_or_none(3);

    let mut user_passwd = Value::none();
    let mut proxy_passwd = Value::none();
    let (host, selector, realhost) = if is_str(interp, &url)? {
        let (mut h, sel) = split_call(interp, "_splithost", url.clone())?;
        if truthy(interp, &h)? {
            let (up, h2) = split_call(interp, "_splituser", h)?;
            user_passwd = up;
            h = call_global(interp, &["unquote"], &[h2])?;
        }
        let rh = h.clone();
        (h, sel, rh)
    } else {
        let (h0, mut sel) = unpack2(interp, &url)?;
        let (pp, mut h) = split_call(interp, "_splituser", h0)?;
        proxy_passwd = pp;
        let (urltype, rest) = split_call(interp, "_splittype", sel.clone())?;
        url = rest.clone();
        let ut_low = method(interp, &urltype, "lower", &[])?;
        let rh = if !eq_str(interp, &ut_low, "http")? {
            Value::none()
        } else {
            let (mut rh0, rest2) = split_call(interp, "_splithost", rest)?;
            if truthy(interp, &rh0)? {
                let (up, rh1) = split_call(interp, "_splituser", rh0)?;
                user_passwd = up;
                rh0 = rh1;
            }
            if truthy(interp, &user_passwd)? {
                sel = percent_str(
                    interp,
                    "%s://%s%s",
                    Value::tuple(vec![urltype, rh0.clone(), rest2]),
                )?;
            }
            let bypass = call_global(interp, &["proxy_bypass"], std::slice::from_ref(&rh0))?;
            if truthy(interp, &bypass)? {
                h = rh0.clone();
            }
            rh0
        };
        (h, sel, rh)
    };

    if falsy(interp, &host)? {
        return Err(os_error(
            &[Value::string("http error"), Value::string("no host given")],
            interp,
        ));
    }

    let proxy_auth = if truthy(interp, &proxy_passwd)? {
        let uq = call_global(interp, &["unquote"], &[proxy_passwd])?;
        let enc = method(interp, &uq, "encode", &[])?;
        let b64 = call_global(interp, &["base64", "b64encode"], &[enc])?;
        method(interp, &b64, "decode", &[Value::string("ascii")])?
    } else {
        Value::none()
    };

    let auth = if truthy(interp, &user_passwd)? {
        let uq = call_global(interp, &["unquote"], &[user_passwd])?;
        let enc = method(interp, &uq, "encode", &[])?;
        let b64 = call_global(interp, &["base64", "b64encode"], &[enc])?;
        method(interp, &b64, "decode", &[Value::string("ascii")])?
    } else {
        Value::none()
    };

    let http_conn = call(interp, connection_factory, &[host])?;
    let headers = Value::dict(PyDict::default());
    if truthy(interp, &proxy_auth)? {
        let val = percent_str(interp, "Basic %s", proxy_auth)?;
        setitem(interp, &headers, Value::string("Proxy-Authorization"), val)?;
    }
    if truthy(interp, &auth)? {
        let val = percent_str(interp, "Basic %s", auth)?;
        setitem(interp, &headers, Value::string("Authorization"), val)?;
    }
    if truthy(interp, &realhost)? {
        setitem(interp, &headers, Value::string("Host"), realhost)?;
    }
    setitem(
        interp,
        &headers,
        Value::string("Connection"),
        Value::string("close"),
    )?;

    let addheaders = attr(interp, &this, "addheaders")?;
    for pair in interp.collect_iterable(&addheaders)? {
        let (h, v) = unpack2(interp, &pair)?;
        setitem(interp, &headers, h, v)?;
    }

    if !data.is_none() {
        setitem(
            interp,
            &headers,
            Value::string("Content-Type"),
            Value::string("application/x-www-form-urlencoded"),
        )?;
        method(
            interp,
            &http_conn,
            "request",
            &[Value::string("POST"), selector, data.clone(), headers],
        )?;
    } else {
        method_kw(
            interp,
            &http_conn,
            "request",
            &[Value::string("GET"), selector],
            &[("headers", headers)],
        )?;
    }

    let bad_status = global_path(interp, &["http", "client", "BadStatusLine"])?;
    let response = try_except(
        interp,
        |interp| method(interp, &http_conn, "getresponse", &[]),
        |_interp, exc| Ok(exc_is(exc, &bad_status)),
        |interp, _exc| {
            Err(raise_global(
                interp,
                "URLError",
                &[Value::string("http protocol error: bad status line")],
            ))
        },
    )?;

    let status = attr(interp, &response, "status")?;
    let is_2xx = compare(interp, &Value::int(200), BinaryOp::Le, &status)?
        && compare(interp, &status, BinaryOp::Lt, &Value::int(300))?;
    if is_2xx {
        let msg = attr(interp, &response, "msg")?;
        let full = binary(interp, &Value::string("http:"), BinaryOp::Add, &url)?;
        call_global(interp, &["addinfourl"], &[response, msg, full, status])
    } else {
        let fp = attr(interp, &response, "fp")?;
        let reason = attr(interp, &response, "reason")?;
        let msg = attr(interp, &response, "msg")?;
        method(
            interp,
            &this,
            "http_error",
            &[url, fp, status, reason, msg, data],
        )
    }
}

pub(super) fn urlopener_open_http(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_HTTP, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let data = b.take_or_none(2);
    let conn_cls = global_path(interp, &["http", "client", "HTTPConnection"])?;
    method(interp, &this, "_open_generic_http", &[conn_cls, url, data])
}

pub(super) fn urlopener_http_error(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_HTTP_ERROR, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let data = b.take_or_none(6);

    let name_val = percent_str(interp, "http_error_%d", errcode.clone())?;
    let name = str_of(interp, &name_val)?
        .as_str()
        .unwrap_or_default()
        .to_string();
    if hasattr(interp, &this, &name)? {
        let m = attr(interp, &this, &name)?;
        let res = if data.is_none() {
            call(
                interp,
                m,
                &[
                    url.clone(),
                    fp.clone(),
                    errcode.clone(),
                    errmsg.clone(),
                    headers.clone(),
                ],
            )?
        } else {
            call(
                interp,
                m,
                &[
                    url.clone(),
                    fp.clone(),
                    errcode.clone(),
                    errmsg.clone(),
                    headers.clone(),
                    data,
                ],
            )?
        };
        if truthy(interp, &res)? {
            return Ok(res);
        }
    }
    method(
        interp,
        &this,
        "http_error_default",
        &[url, fp, errcode, errmsg, headers],
    )
}

pub(super) fn urlopener_http_error_default(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_HTTP_ERROR_DEFAULT, args)?;
    let _this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);

    method(interp, &fp, "close", &[])?;
    Err(raise_global(
        interp,
        "HTTPError",
        &[url, errcode, errmsg, headers, Value::none()],
    ))
}

pub(super) fn urlopener_https_connection(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_HTTPS_CONN, args)?;
    let this = b.take_or_none(0);
    let host = b.take_or_none(1);

    let key_file = attr(interp, &this, "key_file")?;
    let cert_file = attr(interp, &this, "cert_file")?;
    let context = if truthy(interp, &key_file)? || truthy(interp, &cert_file)? {
        let http_version =
            global_path(interp, &["http", "client", "HTTPSConnection", "_http_vsn"])?;
        let ctx = call_global(
            interp,
            &["http", "client", "_create_https_context"],
            &[http_version],
        )?;
        method(interp, &ctx, "load_cert_chain", &[cert_file, key_file])?;
        if let Ok(pha) = attr(interp, &ctx, "post_handshake_auth")
            && !pha.is_none()
        {
            set_attr(interp, &ctx, "post_handshake_auth", Value::bool_(true))?;
        }
        ctx
    } else {
        Value::none()
    };
    call_global_kw(
        interp,
        &["http", "client", "HTTPSConnection"],
        &[host],
        &[("context", context)],
    )
}

pub(super) fn urlopener_open_https(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_HTTP, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let data = b.take_or_none(2);
    let factory = attr(interp, &this, "_https_connection")?;
    method(interp, &this, "_open_generic_http", &[factory, url, data])
}

pub(super) fn urlopener_open_file(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_URL, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);

    if !is_str(interp, &url)? {
        return Err(raise_global(
            interp,
            "URLError",
            &[Value::string(
                "file error: proxy support for file protocol currently not implemented",
            )],
        ));
    }
    let url_s = str_of(interp, &url)?;
    let s = url_s.as_str().unwrap_or_default();
    if s.starts_with("//")
        && !s.starts_with("///")
        && !s[2..].to_ascii_lowercase().starts_with("localhost/")
    {
        return Err(value_error("file:// scheme is supported only on localhost"));
    }
    method(interp, &this, "open_local_file", &[url])
}

pub(super) fn urlopener_open_local_file(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_URL, args)?;
    let _this = b.take_or_none(0);
    let url = b.take_or_none(1);

    let email_utils = interp.load_module("email.utils")?;
    let mimetypes = interp.load_module("mimetypes")?;

    let (host, file) = split_call(interp, "_splithost", url.clone())?;
    let localname = call_global(interp, &["url2pathname"], std::slice::from_ref(&file))?;
    let stats = try_except(
        interp,
        |interp| call_global(interp, &["os", "stat"], std::slice::from_ref(&localname)),
        |_interp, exc| Ok(exc_is_builtin(exc, "OSError")),
        |interp, exc| {
            let strerror = attr(interp, exc, "strerror")?;
            let filename = attr(interp, exc, "filename")?;
            Err(raise_global(interp, "URLError", &[strerror, filename]))
        },
    )?;
    let size = attr(interp, &stats, "st_size")?;
    let mtime = attr(interp, &stats, "st_mtime")?;
    let modified = method_kw(
        interp,
        &email_utils,
        "formatdate",
        &[mtime],
        &[("usegmt", Value::bool_(true))],
    )?;
    let guess = method(interp, &mimetypes, "guess_type", std::slice::from_ref(&url))?;
    let mtype = getitem(interp, &guess, Value::int(0))?;
    let mtype_val = if truthy(interp, &mtype)? {
        mtype
    } else {
        Value::string("text/plain")
    };
    let hdr_str = percent_str(
        interp,
        "Content-Type: %s\nContent-Length: %d\nLast-modified: %s\n",
        Value::tuple(vec![mtype_val, size, modified]),
    )?;
    let headers = call_global(interp, &["email", "message_from_string"], &[hdr_str])?;

    let file_s = str_of(interp, &file)?;
    let fs = file_s.as_str().unwrap_or_default();
    if falsy(interp, &host)? {
        let urlfile = if fs.starts_with('/') {
            binary(interp, &Value::string("file://"), BinaryOp::Add, &file)?
        } else {
            file
        };
        let fp = call_builtin(interp, "open", &[localname, Value::string("rb")])?;
        return call_global(interp, &["addinfourl"], &[fp, headers, urlfile]);
    }
    let (host, port) = split_call(interp, "_splitport", host)?;
    if falsy(interp, &port)? {
        let ip = call_global(interp, &["socket", "gethostbyname"], &[host])?;
        let lh = call_global(interp, &["localhost"], &[])?;
        let th = call_global(interp, &["thishost"], &[])?;
        let all_hosts = binary(interp, &Value::tuple(vec![lh]), BinaryOp::Add, &th)?;
        if contains(interp, &ip, &all_hosts)? {
            let urlfile = if fs.starts_with('/') {
                binary(interp, &Value::string("file://"), BinaryOp::Add, &file)?
            } else if fs.starts_with("./") {
                let us = str_of(interp, &url)?;
                return Err(value_error(format!(
                    "local file url may start with / or file:. Unknown url of type: {}",
                    us.as_str().unwrap_or_default()
                )));
            } else {
                file
            };
            let fp = call_builtin(interp, "open", &[localname, Value::string("rb")])?;
            return call_global(interp, &["addinfourl"], &[fp, headers, urlfile]);
        }
    }
    Err(raise_global(
        interp,
        "URLError",
        &[Value::string("local file error: not on local host")],
    ))
}

pub(super) fn urlopener_open_ftp(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_URL, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);

    if !is_str(interp, &url)? {
        return Err(raise_global(
            interp,
            "URLError",
            &[Value::string(
                "ftp error: proxy support for ftp protocol currently not implemented",
            )],
        ));
    }
    let mimetypes = interp.load_module("mimetypes")?;
    let (host, path) = split_call(interp, "_splithost", url.clone())?;
    if falsy(interp, &host)? {
        return Err(raise_global(
            interp,
            "URLError",
            &[Value::string("ftp error: no host given")],
        ));
    }
    let (host, port_val) = split_call(interp, "_splitport", host)?;
    let (user_val, host) = split_call(interp, "_splituser", host)?;
    let (user_raw, passwd_raw) = if truthy(interp, &user_val)? {
        split_call(interp, "_splitpasswd", user_val)?
    } else {
        (user_val, Value::none())
    };
    let host = call_global(interp, &["unquote"], &[host])?;
    let user_arg = if truthy(interp, &user_raw)? {
        user_raw
    } else {
        Value::string("")
    };
    let user = call_global(interp, &["unquote"], &[user_arg])?;
    let passwd_arg = if truthy(interp, &passwd_raw)? {
        passwd_raw
    } else {
        Value::string("")
    };
    let passwd = call_global(interp, &["unquote"], &[passwd_arg])?;
    let host = call_global(interp, &["socket", "gethostbyname"], &[host])?;
    let port = if falsy(interp, &port_val)? {
        let ftplib = interp.load_module("ftplib")?;
        attr(interp, &ftplib, "FTP_PORT")?
    } else {
        call_builtin(interp, "int", &[port_val])?
    };

    let (path, attrs) = split_call(interp, "_splitattr", path)?;
    let path = call_global(interp, &["unquote"], &[path])?;
    let raw_dirs = method(interp, &path, "split", &[Value::string("/")])?;
    let mut dirs_vec = interp.collect_iterable(&raw_dirs)?;
    let file = dirs_vec.pop().unwrap_or_else(|| Value::string(""));
    if let Some(first) = dirs_vec.first()
        && falsy(interp, first)?
    {
        dirs_vec.remove(0);
    }
    if let Some(first) = dirs_vec.first_mut()
        && falsy(interp, first)?
    {
        *first = Value::string("/");
    }
    let dirs = Value::list(dirs_vec);
    let joined = method(
        interp,
        &Value::string("/"),
        "join",
        std::slice::from_ref(&dirs),
    )?;
    let key = Value::tuple(vec![user.clone(), host.clone(), port.clone(), joined]);

    let ftpcache = attr(interp, &this, "ftpcache")?;
    let max_cache = global(interp, "MAXFTPCACHE")?;
    let cache_len = Value::int(len_of(interp, &ftpcache)?);
    if compare(interp, &cache_len, BinaryOp::Gt, &max_cache)? {
        let keys = call_builtin(interp, "list", std::slice::from_ref(&ftpcache))?;
        for k in interp.collect_iterable(&keys)? {
            if compare(interp, &k, BinaryOp::Ne, &key)? {
                let v = getitem(interp, &ftpcache, k.clone())?;
                delitem(interp, &ftpcache, k)?;
                method(interp, &v, "close", &[])?;
            }
        }
    }

    let errs = call_global(interp, &["ftperrors"], &[])?;
    try_except(
        interp,
        |interp| {
            if !contains(interp, &key, &ftpcache)? {
                let fw = call_global(interp, &["ftpwrapper"], &[user, passwd, host, port, dirs])?;
                setitem(interp, &ftpcache, key.clone(), fw)?;
            }
            let mut xtype = if falsy(interp, &file)? {
                Value::string("D")
            } else {
                Value::string("I")
            };
            for a in interp.collect_iterable(&attrs)? {
                let (k, v) = split_call(interp, "_splitvalue", a)?;
                let low = method(interp, &k, "lower", &[])?;
                if eq_str(interp, &low, "type")?
                    && let Some(vs) = v.as_str()
                    && matches!(vs, "a" | "A" | "i" | "I" | "d" | "D")
                {
                    xtype = Value::string(vs.to_ascii_uppercase());
                }
            }
            let fw = getitem(interp, &ftpcache, key)?;
            let retr_pair = method(interp, &fw, "retrfile", &[file, xtype])?;
            let (fp, retrlen) = unpack2(interp, &retr_pair)?;
            let full = binary(interp, &Value::string("ftp:"), BinaryOp::Add, &url)?;
            let guess = method(
                interp,
                &mimetypes,
                "guess_type",
                std::slice::from_ref(&full),
            )?;
            let mtype = getitem(interp, &guess, Value::int(0))?;
            let mut hdr_buf = String::new();
            if truthy(interp, &mtype)? {
                hdr_buf.push_str(&format!(
                    "Content-Type: {}\n",
                    str_of(interp, &mtype)?.as_str().unwrap_or_default()
                ));
            }
            if !retrlen.is_none() && compare(interp, &retrlen, BinaryOp::Ge, &Value::int(0))? {
                hdr_buf.push_str(&format!(
                    "Content-Length: {}\n",
                    str_of(interp, &retrlen)?.as_str().unwrap_or_default()
                ));
            }
            let headers = call_global(
                interp,
                &["email", "message_from_string"],
                &[Value::string(hdr_buf)],
            )?;
            call_global(interp, &["addinfourl"], &[fp, headers, full])
        },
        |interp, exc| exc_is_any(interp, exc, &errs),
        |interp, exc| {
            let msg = format!(
                "ftp error: {}",
                str_of(interp, exc)?.as_str().unwrap_or_default()
            );
            let err = raise_global(interp, "URLError", &[Value::string(msg)]);
            Err(raise_from(interp, err, exc))
        },
    )
}

pub(super) fn urlopener_open_data(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_OPEN_DATA, args)?;
    let _this = b.take_or_none(0);
    let url = b.take_or_none(1);

    if !is_str(interp, &url)? {
        return Err(raise_global(
            interp,
            "URLError",
            &[Value::string(
                "data error: proxy support for data protocol currently not implemented",
            )],
        ));
    }
    let url_s = str_of(interp, &url)?;
    let s = url_s.as_str().unwrap_or_default();
    let Some((raw_type, raw_data)) = s.split_once(',') else {
        return Err(os_error(
            &[Value::string("data error"), Value::string("bad data URL")],
            interp,
        ));
    };
    let mut ctype = if raw_type.is_empty() {
        "text/plain;charset=US-ASCII"
    } else {
        raw_type
    };
    let encoding = if let Some(semi) = ctype.rfind(';')
        && !ctype[semi..].contains('=')
    {
        let enc = &ctype[semi + 1..];
        ctype = &ctype[..semi];
        enc
    } else {
        ""
    };

    let now = call_global(interp, &["time", "time"], &[])?;
    let gm = call_global(interp, &["time", "gmtime"], &[now])?;
    let date = call_global(
        interp,
        &["time", "strftime"],
        &[Value::string("%a, %d %b %Y %H:%M:%S GMT"), gm],
    )?;

    let decoded = if encoding == "base64" {
        let enc_ascii = method(
            interp,
            &Value::string(raw_data),
            "encode",
            &[Value::string("ascii")],
        )?;
        let raw_bytes = call_global(interp, &["base64", "decodebytes"], &[enc_ascii])?;
        method(interp, &raw_bytes, "decode", &[Value::string("latin-1")])?
    } else {
        call_global(interp, &["unquote"], &[Value::string(raw_data)])?
    };
    let decoded_len = len_of(interp, &decoded)?;
    let msg = format!(
        "Date: {}\nContent-type: {}\nContent-Length: {}\n\n{}",
        str_of(interp, &date)?.as_str().unwrap_or_default(),
        ctype,
        decoded_len,
        str_of(interp, &decoded)?.as_str().unwrap_or_default()
    );
    let msg_val = Value::string(msg);
    let headers = call_global(
        interp,
        &["email", "message_from_string"],
        std::slice::from_ref(&msg_val),
    )?;
    let f = call_global(interp, &["io", "StringIO"], &[msg_val])?;
    call_global(interp, &["addinfourl"], &[f, headers, url])
}

// ── FancyURLopener ───────────────────────────────────────────────────────────

pub(super) fn fancy_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.is_empty() {
        return Err(type_error(
            "FancyURLopener.__init__() missing 1 required positional argument: 'self'".to_string(),
        ));
    }
    let this = args[0].value.clone();
    let mut pos = vec![this.clone()];
    let mut kw = Vec::new();
    for arg in &args[1..] {
        match &arg.name {
            Some(n) => kw.push((n.clone(), arg.value.clone())),
            None => pos.push(arg.value.clone()),
        }
    }
    let base_init = global_path(interp, &["URLopener", "__init__"])?;
    call_expanded(interp, base_init, pos, kw)?;
    set_attr(interp, &this, "auth_cache", Value::dict(PyDict::default()))?;
    set_attr(interp, &this, "tries", Value::int(0))?;
    set_attr(interp, &this, "maxtries", Value::int(10))?;
    Ok(Value::none())
}

pub(super) fn fancy_http_error_default(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPENER_HTTP_ERROR_DEFAULT, args)?;
    let _this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let _errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let full = binary(interp, &Value::string("http:"), BinaryOp::Add, &url)?;
    call_global(interp, &["addinfourl"], &[fp, headers, full, errcode])
}

pub(super) fn fancy_http_error_302(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_30X, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let data = b.take_or_none(6);

    let tries = attr(interp, &this, "tries")?;
    let next = binary(interp, &tries, BinaryOp::Add, &Value::int(1))?;
    set_attr(interp, &this, "tries", next.clone())?;

    try_finally(
        interp,
        |interp| {
            let maxtries = attr(interp, &this, "maxtries")?;
            if truthy(interp, &maxtries)? && compare(interp, &next, BinaryOp::Ge, &maxtries)? {
                let meth = if hasattr(interp, &this, "http_error_500")? {
                    attr(interp, &this, "http_error_500")?
                } else {
                    attr(interp, &this, "http_error_default")?
                };
                return call(
                    interp,
                    meth,
                    &[
                        url,
                        fp,
                        Value::int(500),
                        Value::string("Internal Server Error: Redirect Recursion"),
                        headers,
                    ],
                );
            }
            method(
                interp,
                &this,
                "redirect_internal",
                &[url, fp, errcode, errmsg, headers, data],
            )
        },
        |interp| {
            set_attr(interp, &this, "tries", Value::int(0))?;
            Ok(())
        },
    )
}

pub(super) fn fancy_redirect_internal(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_REDIRECT, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let _data = b.take_or_none(6);

    let newurl = if contains(interp, &Value::string("location"), &headers)? {
        getitem(interp, &headers, Value::string("location"))?
    } else if contains(interp, &Value::string("uri"), &headers)? {
        getitem(interp, &headers, Value::string("uri"))?
    } else {
        return Ok(Value::none());
    };
    method(interp, &fp, "close", &[])?;

    let req_type = attr(interp, &this, "type")?;
    let prefix = binary(interp, &req_type, BinaryOp::Add, &Value::string(":"))?;
    let base = binary(interp, &prefix, BinaryOp::Add, &url)?;
    let joined = call_global(interp, &["urljoin"], &[base, newurl])?;
    let urlparts = call_global(interp, &["urlparse"], std::slice::from_ref(&joined))?;
    let scheme = attr(interp, &urlparts, "scheme")?;
    let allowed = eq_str(interp, &scheme, "http")?
        || eq_str(interp, &scheme, "https")?
        || eq_str(interp, &scheme, "ftp")?
        || eq_str(interp, &scheme, "")?;
    if !allowed {
        let suffix = percent_str(
            interp,
            " Redirection to url '%s' is not allowed.",
            joined.clone(),
        )?;
        let full_msg = binary(interp, &errmsg, BinaryOp::Add, &suffix)?;
        return Err(raise_global(
            interp,
            "HTTPError",
            &[joined, errcode, full_msg, headers, fp],
        ));
    }
    method(interp, &this, "open", &[joined])
}

pub(super) fn fancy_http_error_301_303(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_30X, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let data = b.take_or_none(6);
    method(
        interp,
        &this,
        "http_error_302",
        &[url, fp, errcode, errmsg, headers, data],
    )
}

pub(super) fn fancy_http_error_307(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_30X, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let data = b.take_or_none(6);
    if data.is_none() {
        method(
            interp,
            &this,
            "http_error_302",
            &[url, fp, errcode, errmsg, headers, data],
        )
    } else {
        method(
            interp,
            &this,
            "http_error_default",
            &[url, fp, errcode, errmsg, headers],
        )
    }
}

pub(super) fn fancy_http_error_308(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_30X, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let data = b.take_or_none(6);
    if data.is_none() {
        method(
            interp,
            &this,
            "http_error_301",
            &[url, fp, errcode, errmsg, headers, data],
        )
    } else {
        method(
            interp,
            &this,
            "http_error_default",
            &[url, fp, errcode, errmsg, headers],
        )
    }
}

fn fancy_http_error_auth(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    hdr_key: &str,
    prefix: &str,
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_40X, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let fp = b.take_or_none(2);
    let errcode = b.take_or_none(3);
    let errmsg = b.take_or_none(4);
    let headers = b.take_or_none(5);
    let data = b.take_or_none(6);
    let retry = b.take_or(7, || Value::bool_(false));

    let base_default = global_path(interp, &["URLopener", "http_error_default"])?;
    let fail = |interp: &mut Interpreter| -> Result<Value> {
        call(
            interp,
            base_default.clone(),
            &[
                this.clone(),
                url.clone(),
                fp.clone(),
                errcode.clone(),
                errmsg.clone(),
                headers.clone(),
            ],
        )
    };

    if !contains(interp, &Value::string(hdr_key), &headers)? {
        return fail(interp);
    }
    let stuff = getitem(interp, &headers, Value::string(hdr_key))?;
    let m = call_global(
        interp,
        &["re", "match"],
        &[
            Value::string(r#"[ \t]*([^ \t]+)[ \t]+realm="([^"]*)""#),
            stuff,
        ],
    )?;
    if falsy(interp, &m)? {
        return fail(interp);
    }
    let groups = method(interp, &m, "groups", &[])?;
    let (scheme, realm) = unpack2(interp, &groups)?;
    let low = method(interp, &scheme, "lower", &[])?;
    if !eq_str(interp, &low, "basic")? {
        return fail(interp);
    }
    if falsy(interp, &retry)? {
        return fail(interp);
    }
    let req_type = attr(interp, &this, "type")?;
    let rt = str_of(interp, &req_type)?;
    let name = format!("{prefix}{}_basic_auth", rt.as_str().unwrap_or_default());
    let meth = attr(interp, &this, &name)?;
    if data.is_none() {
        call(interp, meth, &[url, realm])
    } else {
        call(interp, meth, &[url, realm, data])
    }
}

pub(super) fn fancy_http_error_401(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    fancy_http_error_auth(interp, args, "www-authenticate", "retry_")
}

pub(super) fn fancy_http_error_407(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    fancy_http_error_auth(interp, args, "proxy-authenticate", "retry_proxy_")
}

fn fancy_retry_proxy_basic(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    scheme: &str,
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_RETRY_AUTH, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let realm = b.take_or_none(2);
    let data = b.take_or_none(3);

    let (host, selector) = split_call(interp, "_splithost", url)?;
    let newurl = Value::string(format!(
        "{scheme}://{}{}",
        str_of(interp, &host)?.as_str().unwrap_or_default(),
        str_of(interp, &selector)?.as_str().unwrap_or_default()
    ));
    let proxies = attr(interp, &this, "proxies")?;
    let proxy = getitem(interp, &proxies, Value::string(scheme))?;
    let (_, proxyhost) = split_call(interp, "_splittype", proxy)?;
    let (proxyhost, proxyselector) = split_call(interp, "_splithost", proxyhost)?;
    let ph_s = str_of(interp, &proxyhost)?;
    let ph_raw = ph_s.as_str().unwrap_or_default();
    let idx = ph_raw.find('@').map_or(0, |p| p + 1);
    let ph_clean = Value::string(&ph_raw[idx..]);
    let up = method(
        interp,
        &this,
        "get_user_passwd",
        &[ph_clean.clone(), realm, Value::int(idx as i64)],
    )?;
    let (user, passwd) = unpack2(interp, &up)?;
    if falsy(interp, &user)? && falsy(interp, &passwd)? {
        return Ok(Value::none());
    }
    let qu = call_global_kw(interp, &["quote"], &[user], &[("safe", Value::string(""))])?;
    let qp = call_global_kw(
        interp,
        &["quote"],
        &[passwd],
        &[("safe", Value::string(""))],
    )?;
    let full_proxy = format!(
        "{scheme}://{}:{}@{}{}",
        str_of(interp, &qu)?.as_str().unwrap_or_default(),
        str_of(interp, &qp)?.as_str().unwrap_or_default(),
        str_of(interp, &ph_clean)?.as_str().unwrap_or_default(),
        str_of(interp, &proxyselector)?.as_str().unwrap_or_default(),
    );
    setitem(
        interp,
        &proxies,
        Value::string(scheme),
        Value::string(full_proxy),
    )?;
    if data.is_none() {
        method(interp, &this, "open", &[newurl])
    } else {
        method(interp, &this, "open", &[newurl, data])
    }
}

fn fancy_retry_direct_basic(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    scheme: &str,
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_RETRY_AUTH, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let realm = b.take_or_none(2);
    let data = b.take_or_none(3);

    let (host, selector) = split_call(interp, "_splithost", url)?;
    let h_s = str_of(interp, &host)?;
    let h_raw = h_s.as_str().unwrap_or_default();
    let idx = h_raw.find('@').map_or(0, |p| p + 1);
    let h_clean = Value::string(&h_raw[idx..]);
    let up = method(
        interp,
        &this,
        "get_user_passwd",
        &[h_clean.clone(), realm, Value::int(idx as i64)],
    )?;
    let (user, passwd) = unpack2(interp, &up)?;
    if falsy(interp, &user)? && falsy(interp, &passwd)? {
        return Ok(Value::none());
    }
    let qu = call_global_kw(interp, &["quote"], &[user], &[("safe", Value::string(""))])?;
    let qp = call_global_kw(
        interp,
        &["quote"],
        &[passwd],
        &[("safe", Value::string(""))],
    )?;
    let newurl = format!(
        "{scheme}://{}:{}@{}{}",
        str_of(interp, &qu)?.as_str().unwrap_or_default(),
        str_of(interp, &qp)?.as_str().unwrap_or_default(),
        str_of(interp, &h_clean)?.as_str().unwrap_or_default(),
        str_of(interp, &selector)?.as_str().unwrap_or_default(),
    );
    if data.is_none() {
        method(interp, &this, "open", &[Value::string(newurl)])
    } else {
        method(interp, &this, "open", &[Value::string(newurl), data])
    }
}

pub(super) fn fancy_retry_proxy_http(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    fancy_retry_proxy_basic(interp, args, "http")
}

pub(super) fn fancy_retry_proxy_https(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    fancy_retry_proxy_basic(interp, args, "https")
}

pub(super) fn fancy_retry_http(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    fancy_retry_direct_basic(interp, args, "http")
}

pub(super) fn fancy_retry_https(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    fancy_retry_direct_basic(interp, args, "https")
}

pub(super) fn fancy_get_user_passwd(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_GET_UP, args)?;
    let this = b.take_or_none(0);
    let host = b.take_or_none(1);
    let realm = b.take_or_none(2);
    let clear_cache = b.take_or(3, || Value::int(0));

    let host_low = method(interp, &host, "lower", &[])?;
    let key = Value::string(format!(
        "{}@{}",
        str_of(interp, &realm)?.as_str().unwrap_or_default(),
        str_of(interp, &host_low)?.as_str().unwrap_or_default()
    ));
    let cache = attr(interp, &this, "auth_cache")?;
    if contains(interp, &key, &cache)? {
        if truthy(interp, &clear_cache)? {
            delitem(interp, &cache, key.clone())?;
        } else {
            return getitem(interp, &cache, key);
        }
    }
    let up = method(interp, &this, "prompt_user_passwd", &[host, realm])?;
    let (user, passwd) = unpack2(interp, &up)?;
    if truthy(interp, &user)? || truthy(interp, &passwd)? {
        setitem(
            interp,
            &cache,
            key,
            Value::tuple(vec![user.clone(), passwd.clone()]),
        )?;
    }
    Ok(Value::tuple(vec![user, passwd]))
}

pub(super) fn fancy_prompt_user_passwd(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FANCY_PROMPT, args)?;
    let _this = b.take_or_none(0);
    let host = b.take_or_none(1);
    let realm = b.take_or_none(2);

    let getpass = interp.load_module("getpass")?;
    try_except(
        interp,
        |interp| {
            let prompt1 = percent_str(
                interp,
                "Enter username for %s at %s: ",
                Value::tuple(vec![realm.clone(), host.clone()]),
            )?;
            let user = call_builtin(interp, "input", &[prompt1])?;
            let prompt2 = percent_str(
                interp,
                "Enter password for %s in %s at %s: ",
                Value::tuple(vec![user.clone(), realm, host]),
            )?;
            let passwd = method(interp, &getpass, "getpass", &[prompt2])?;
            Ok(Value::tuple(vec![user, passwd]))
        },
        |_interp, exc| Ok(exc_is_builtin(exc, "KeyboardInterrupt")),
        |interp, _exc| {
            call_builtin(interp, "print", &[])?;
            Ok(Value::tuple(vec![Value::none(), Value::none()]))
        },
    )
}

// ── Utility functions ────────────────────────────────────────────────────────

pub(super) fn localhost(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_NOARGS, args)?;
    if let Some(cached) = support::get_cached_localhost()? {
        return Ok(cached);
    }
    let ip = call_global(
        interp,
        &["socket", "gethostbyname"],
        &[Value::string("localhost")],
    )?;
    support::set_cached_localhost(ip.clone())?;
    Ok(ip)
}

pub(super) fn thishost(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_NOARGS, args)?;
    if let Some(cached) = support::get_cached_thishost()? {
        return Ok(cached);
    }
    let gaierror = global_path(interp, &["socket", "gaierror"])?;
    let ips = try_except(
        interp,
        |interp| {
            let hostname = call_global(interp, &["socket", "gethostname"], &[])?;
            let res = call_global(interp, &["socket", "gethostbyname_ex"], &[hostname])?;
            let list = getitem(interp, &res, Value::int(2))?;
            call_builtin(interp, "tuple", &[list])
        },
        |_interp, exc| Ok(exc_is(exc, &gaierror)),
        |interp, _exc| {
            let res = call_global(
                interp,
                &["socket", "gethostbyname_ex"],
                &[Value::string("localhost")],
            )?;
            let list = getitem(interp, &res, Value::int(2))?;
            call_builtin(interp, "tuple", &[list])
        },
    )?;
    support::set_cached_thishost(ips.clone())?;
    Ok(ips)
}

pub(super) fn ftperrors(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_NOARGS, args)?;
    if let Some(cached) = support::get_cached_ftperrors()? {
        return Ok(cached);
    }
    let ftplib = interp.load_module("ftplib")?;
    let all_errors = attr(interp, &ftplib, "all_errors")?;
    support::set_cached_ftperrors(all_errors.clone())?;
    Ok(all_errors)
}

pub(super) fn noheaders(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_NOARGS, args)?;
    if let Some(cached) = support::get_cached_noheaders()? {
        return Ok(cached);
    }
    let msg = call_global(
        interp,
        &["email", "message_from_string"],
        &[Value::string("")],
    )?;
    support::set_cached_noheaders(msg.clone())?;
    Ok(msg)
}

#[cfg(not(windows))]
pub(super) fn url2pathname_posix(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_URL2PATHNAME, args)?;
    let pathname = b.take_or_none(0);
    call_global(interp, &["unquote"], &[pathname])
}

#[cfg(not(windows))]
pub(super) fn pathname2url_posix(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PATHNAME2URL, args)?;
    let pathname = b.take_or_none(0);
    call_global(interp, &["quote"], &[pathname])
}

// ── Proxy handling ───────────────────────────────────────────────────────────

pub(super) fn getproxies_environment(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = args::bind(&SIG_NOARGS, args)?;
    let environ = global_path(interp, &["os", "environ"])?;
    let keys = method(interp, &environ, "keys", &[])?;
    let proxies = Value::dict(PyDict::default());
    let mut environment: Vec<(String, Value, String)> = Vec::new();

    for name_val in interp.collect_iterable(&keys)? {
        let name_s = str_of(interp, &name_val)?;
        let name = name_s.as_str().unwrap_or_default();
        if name.len() > 5
            && name.as_bytes()[name.len() - 6] == b'_'
            && name[name.len() - 5..].eq_ignore_ascii_case("proxy")
        {
            let value = getitem(interp, &environ, name_val.clone())?;
            let proxy_name = name[..name.len() - 6].to_ascii_lowercase();
            if truthy(interp, &value)? {
                setitem(interp, &proxies, Value::string(&proxy_name), value.clone())?;
            }
            environment.push((name.to_string(), value, proxy_name));
        }
    }

    if contains(interp, &Value::string("REQUEST_METHOD"), &environ)? {
        method(
            interp,
            &proxies,
            "pop",
            &[Value::string("http"), Value::none()],
        )?;
    }

    for (name, value, proxy_name) in environment {
        if name.ends_with("_proxy") {
            if truthy(interp, &value)? {
                setitem(interp, &proxies, Value::string(&proxy_name), value)?;
            } else {
                method(
                    interp,
                    &proxies,
                    "pop",
                    &[Value::string(&proxy_name), Value::none()],
                )?;
            }
        }
    }

    Ok(proxies)
}

pub(super) fn proxy_bypass_environment(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PROXY_BYPASS_ENV, args)?;
    let host = b.take_or_none(0);
    let proxies = match b.take(1) {
        Some(p) if !p.is_none() => p,
        _ => call_global(interp, &["getproxies_environment"], &[])?,
    };

    let no_proxy = try_except(
        interp,
        |interp| {
            let v = getitem(interp, &proxies, Value::string("no"))?;
            Ok(Some(v))
        },
        |_interp, exc| Ok(exc_is_builtin(exc, "KeyError")),
        |_interp, _exc| Ok(None),
    )?;
    let Some(no_proxy) = no_proxy else {
        return Ok(Value::bool_(false));
    };

    if eq_str(interp, &no_proxy, "*")? {
        return Ok(Value::bool_(true));
    }

    let host_low = method(interp, &host, "lower", &[])?;
    let host_s = str_of(interp, &host_low)?;
    let host_str = host_s.as_str().unwrap_or_default().to_string();
    let (hostonly_val, _) = split_call(interp, "_splitport", host_low)?;
    let hostonly_s = str_of(interp, &hostonly_val)?;
    let hostonly = hostonly_s.as_str().unwrap_or_default().to_string();

    let no_proxy_s = str_of(interp, &no_proxy)?;
    for raw in no_proxy_s.as_str().unwrap_or_default().split(',') {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let name = trimmed.trim_start_matches('.').to_ascii_lowercase();
            if hostonly == name || host_str == name {
                return Ok(Value::bool_(true));
            }
            let dotted = format!(".{name}");
            if hostonly.ends_with(&dotted) || host_str.ends_with(&dotted) {
                return Ok(Value::bool_(true));
            }
        }
    }
    Ok(Value::bool_(false))
}

pub(super) fn proxy_bypass_macosx_sysconf(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PROXY_BYPASS_MAC, args)?;
    let host = b.take_or_none(0);
    let proxy_settings = b.take_or_none(1);

    let fnmatch_mod = interp.load_module("fnmatch")?;
    let fnmatch_fn = attr(interp, &fnmatch_mod, "fnmatch")?;
    let ipaddress = interp.load_module("ipaddress")?;
    let addr_err = attr(interp, &ipaddress, "AddressValueError")?;
    let ipv4_cls = attr(interp, &ipaddress, "IPv4Address")?;

    let (hostonly, _port) = split_call(interp, "_splitport", host.clone())?;

    let host_s = str_of(interp, &host)?;
    if !host_s.as_str().unwrap_or_default().contains('.') {
        let exc_simple = getitem(interp, &proxy_settings, Value::string("exclude_simple"))?;
        if truthy(interp, &exc_simple)? {
            return Ok(Value::bool_(true));
        }
    }

    let host_ip: Option<u32> = try_except(
        interp,
        |interp| {
            let addr = call(interp, ipv4_cls, &[hostonly])?;
            let as_int = call_builtin(interp, "int", &[addr])?;
            match as_int.kind() {
                ValueKind::Int(n) => Ok(Some(n as u32)),
                _ => Ok(None),
            }
        },
        |_interp, exc| Ok(exc_is(exc, &addr_err)),
        |_interp, _exc| Ok(None),
    )?;

    let exceptions = method(
        interp,
        &proxy_settings,
        "get",
        &[Value::string("exceptions"), Value::tuple(Vec::new())],
    )?;

    for val in interp.collect_iterable(&exceptions)? {
        if falsy(interp, &val)? {
            continue;
        }
        let m = call_global(
            interp,
            &["re", "match"],
            &[Value::string(r"(\d+(?:\.\d+)*)(/\d+)?"), val.clone()],
        )?;
        if !m.is_none()
            && let Some(hip) = host_ip
        {
            let g1 = method(interp, &m, "group", &[Value::int(1)])?;
            let g2 = method(interp, &m, "group", &[Value::int(2)])?;
            let g1_s = str_of(interp, &g1)?;
            let g1_raw = g1_s.as_str().unwrap_or_default();
            let mut parts: Vec<u32> = g1_raw
                .split('.')
                .map(|p| p.parse::<u32>().unwrap_or(0))
                .collect();
            let dots = parts.len();
            while parts.len() < 4 {
                parts.push(0);
            }
            let base = (parts[0] << 24) | (parts[1] << 16) | (parts[2] << 8) | parts[3];
            let mask_bits: i64 = if g2.is_none() {
                (8 * dots) as i64
            } else {
                let g2_s = str_of(interp, &g2)?;
                g2_s.as_str()
                    .unwrap_or_default()
                    .trim_start_matches('/')
                    .parse::<i64>()
                    .unwrap_or(-1)
            };
            if !(0..=32).contains(&mask_bits) {
                continue;
            }
            let shift = (32 - mask_bits) as u32;
            let matched = if shift >= 32 {
                true
            } else {
                (hip >> shift) == (base >> shift)
            };
            if matched {
                return Ok(Value::bool_(true));
            }
        } else {
            let matched = call(interp, fnmatch_fn.clone(), &[host.clone(), val])?;
            if truthy(interp, &matched)? {
                return Ok(Value::bool_(true));
            }
        }
    }
    Ok(Value::bool_(false))
}

pub(super) fn proxy_bypass_winreg_override(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PROXY_BYPASS_WIN, args)?;
    let host = b.take_or_none(0);
    let override_val = b.take_or_none(1);

    let fnmatch_mod = interp.load_module("fnmatch")?;
    let fnmatch_fn = attr(interp, &fnmatch_mod, "fnmatch")?;

    let (host, _) = split_call(interp, "_splitport", host)?;
    let host_s = str_of(interp, &host)?;
    let host_str = host_s.as_str().unwrap_or_default().to_string();
    let ov_s = str_of(interp, &override_val)?;
    for raw in ov_s.as_str().unwrap_or_default().split(';') {
        let test = raw.trim();
        if test == "<local>" {
            if !host_str.contains('.') {
                return Ok(Value::bool_(true));
            }
        } else {
            let matched = call(
                interp,
                fnmatch_fn.clone(),
                &[host.clone(), Value::string(test)],
            )?;
            if truthy(interp, &matched)? {
                return Ok(Value::bool_(true));
            }
        }
    }
    Ok(Value::bool_(false))
}

#[cfg(windows)]
pub(super) fn getproxies_registry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = args::bind(&SIG_NOARGS, args)?;
    let proxies = Value::dict(PyDict::default());
    let Ok(winreg) = interp.load_module("winreg") else {
        return Ok(proxies);
    };
    let _ = try_except(
        interp,
        |interp| {
            let hkcu = attr(interp, &winreg, "HKEY_CURRENT_USER")?;
            let settings = method(
                interp,
                &winreg,
                "OpenKey",
                &[
                    hkcu,
                    Value::string(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"),
                ],
            )?;
            let pe_pair = method(
                interp,
                &winreg,
                "QueryValueEx",
                &[settings.clone(), Value::string("ProxyEnable")],
            )?;
            let proxy_enable = getitem(interp, &pe_pair, Value::int(0))?;
            if truthy(interp, &proxy_enable)? {
                let ps_pair = method(
                    interp,
                    &winreg,
                    "QueryValueEx",
                    &[settings.clone(), Value::string("ProxyServer")],
                )?;
                let ps_item = getitem(interp, &ps_pair, Value::int(0))?;
                let ps_val = str_of(interp, &ps_item)?;
                let mut proxy_server = ps_val.as_str().unwrap_or_default().to_string();
                if !proxy_server.contains('=') && !proxy_server.contains(';') {
                    proxy_server =
                        format!("http={proxy_server};https={proxy_server};ftp={proxy_server}");
                }
                for p in proxy_server.split(';') {
                    if let Some((protocol, addr_raw)) = p.split_once('=') {
                        let mut address = addr_raw.to_string();
                        let has_scheme = call_global(
                            interp,
                            &["re", "match"],
                            &[Value::string("(?:[^/:]+)://"), Value::string(&address)],
                        )?;
                        if falsy(interp, &has_scheme)? {
                            if matches!(protocol, "http" | "https" | "ftp") {
                                address = format!("http://{address}");
                            } else if protocol == "socks" {
                                address = format!("socks://{address}");
                            }
                        }
                        setitem(
                            interp,
                            &proxies,
                            Value::string(protocol),
                            Value::string(address),
                        )?;
                    }
                }
                let socks = method(interp, &proxies, "get", &[Value::string("socks")])?;
                if truthy(interp, &socks)? {
                    let socks_s = str_of(interp, &socks)?;
                    let raw = socks_s.as_str().unwrap_or_default();
                    let addr = if let Some(rest) = raw.strip_prefix("socks://") {
                        format!("socks4://{rest}")
                    } else {
                        raw.to_string()
                    };
                    for proto in ["http", "https"] {
                        let cur = method(interp, &proxies, "get", &[Value::string(proto)])?;
                        if falsy(interp, &cur)? {
                            setitem(interp, &proxies, Value::string(proto), Value::string(&addr))?;
                        }
                    }
                }
            }
            method(interp, &settings, "Close", &[])?;
            Ok(Value::none())
        },
        |_interp, exc| {
            Ok(exc_is_builtin(exc, "OSError")
                || exc_is_builtin(exc, "ValueError")
                || exc_is_builtin(exc, "TypeError"))
        },
        |_interp, _exc| Ok(Value::none()),
    )?;
    Ok(proxies)
}

#[cfg(windows)]
pub(super) fn proxy_bypass_registry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_HOST_ONLY, args)?;
    let host = b.take_or_none(0);
    let Ok(winreg) = interp.load_module("winreg") else {
        return Ok(Value::bool_(false));
    };
    let queried = try_except(
        interp,
        |interp| {
            let hkcu = attr(interp, &winreg, "HKEY_CURRENT_USER")?;
            let settings = method(
                interp,
                &winreg,
                "OpenKey",
                &[
                    hkcu,
                    Value::string(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"),
                ],
            )?;
            let pe_pair = method(
                interp,
                &winreg,
                "QueryValueEx",
                &[settings.clone(), Value::string("ProxyEnable")],
            )?;
            let proxy_enable = getitem(interp, &pe_pair, Value::int(0))?;
            let po_pair = method(
                interp,
                &winreg,
                "QueryValueEx",
                &[settings, Value::string("ProxyOverride")],
            )?;
            let po_item = getitem(interp, &po_pair, Value::int(0))?;
            let proxy_override = str_of(interp, &po_item)?;
            Ok(Some((proxy_enable, proxy_override)))
        },
        |_interp, exc| Ok(exc_is_builtin(exc, "OSError")),
        |_interp, _exc| Ok(None),
    )?;
    let Some((proxy_enable, proxy_override)) = queried else {
        return Ok(Value::bool_(false));
    };
    if falsy(interp, &proxy_enable)? || falsy(interp, &proxy_override)? {
        return Ok(Value::bool_(false));
    }
    call_global(
        interp,
        &["_proxy_bypass_winreg_override"],
        &[host, proxy_override],
    )
}

#[cfg(windows)]
pub(super) fn getproxies_win(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_NOARGS, args)?;
    let env = call_global(interp, &["getproxies_environment"], &[])?;
    if truthy(interp, &env)? {
        return Ok(env);
    }
    call_global(interp, &["getproxies_registry"], &[])
}

#[cfg(windows)]
pub(super) fn proxy_bypass_win(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_HOST_ONLY, args)?;
    let host = b.take_or_none(0);
    let proxies = call_global(interp, &["getproxies_environment"], &[])?;
    if truthy(interp, &proxies)? {
        call_global(interp, &["proxy_bypass_environment"], &[host, proxies])
    } else {
        call_global(interp, &["proxy_bypass_registry"], &[host])
    }
}
