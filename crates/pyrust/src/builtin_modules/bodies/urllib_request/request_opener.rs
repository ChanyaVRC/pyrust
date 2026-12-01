//! Core `urllib.request` entrypoints, `Request`, `OpenerDirector`, and `BaseHandler`.

use std::collections::HashSet;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::support::{
    self, attr, builtin, call, call_builtin, call_expanded, call_global, call_global_kw, compare,
    contains, eq_str, exc_is_builtin, falsy, getattr_opt, getitem, global, hasattr, is_str,
    is_type, isinstance, issubclass, len_of, method, percent_str, raise_global, repr_of, set_attr,
    sig, str_of, truthy, try_except, try_finally, type_error, unpack2, value_error,
};

// ── Signatures ───────────────────────────────────────────────────────────────

const SIG_URLOPEN: Sig = Sig {
    qualname: "urlopen",
    params: &["url", "data", "timeout"],
    defaults: 2,
    kwonly: &["cafile", "capath", "cadefault", "context"],
    var_kw: false,
};
const SIG_INSTALL_OPENER: Sig = sig("install_opener", &["opener"], 0);
const SIG_URLRETRIEVE: Sig = sig("urlretrieve", &["url", "filename", "reporthook", "data"], 3);
const SIG_URLCLEANUP: Sig = sig("urlcleanup", &[], 0);
const SIG_REQUEST_HOST: Sig = sig("request_host", &["request"], 0);

const SIG_REQ_INIT: Sig = sig(
    "Request.__init__",
    &[
        "self",
        "url",
        "data",
        "headers",
        "origin_req_host",
        "unverifiable",
        "method",
    ],
    5,
);
const SIG_REQ_SELF: Sig = sig("Request", &["self"], 0);
const SIG_REQ_SET_FULL_URL: Sig = sig("Request.full_url", &["self", "url"], 0);
const SIG_REQ_SET_DATA: Sig = sig("Request.data", &["self", "data"], 0);
const SIG_REQ_SET_PROXY: Sig = sig("Request.set_proxy", &["self", "host", "type"], 0);
const SIG_REQ_ADD_HEADER: Sig = sig("Request.add_header", &["self", "key", "val"], 0);
const SIG_REQ_ADD_UNRED_HEADER: Sig = sig(
    "Request.add_unredirected_header",
    &["self", "key", "val"],
    0,
);
const SIG_REQ_HAS_HEADER: Sig = sig("Request.has_header", &["self", "header_name"], 0);
const SIG_REQ_GET_HEADER: Sig = sig("Request.get_header", &["self", "header_name", "default"], 1);
const SIG_REQ_REMOVE_HEADER: Sig = sig("Request.remove_header", &["self", "header_name"], 0);

const SIG_OPENER_INIT: Sig = sig("OpenerDirector.__init__", &["self"], 0);
const SIG_OPENER_ADD_HANDLER: Sig = sig("OpenerDirector.add_handler", &["self", "handler"], 0);
const SIG_OPENER_CLOSE: Sig = sig("OpenerDirector.close", &["self"], 0);
const SIG_OPENER_OPEN: Sig = sig(
    "OpenerDirector.open",
    &["self", "fullurl", "data", "timeout"],
    2,
);
const SIG_OPENER_UNDER_OPEN: Sig = sig("OpenerDirector._open", &["self", "req", "data"], 1);

const SIG_BASE_ADD_PARENT: Sig = sig("BaseHandler.add_parent", &["self", "parent"], 0);
const SIG_BASE_CLOSE: Sig = sig("BaseHandler.close", &["self"], 0);
const SIG_BASE_LT: Sig = sig("BaseHandler.__lt__", &["self", "other"], 0);

// ── Top-level functions ──────────────────────────────────────────────────────

pub(super) fn urlopen(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_URLOPEN, args)?;
    let url = b.take_or_none(0);
    let data = b.take_or_none(1);
    let timeout = match b.take(2) {
        Some(t) => t,
        None => support::default_timeout()?,
    };
    let cafile = b.take_or_none(3);
    let capath = b.take_or_none(4);
    let cadefault = b.take_or(5, || Value::bool_(false));
    let context = b.take_or_none(6);

    let opener = if truthy(interp, &cafile)?
        || truthy(interp, &capath)?
        || truthy(interp, &cadefault)?
    {
        let dep_warn = builtin(interp, "DeprecationWarning")?;
        call_global(
            interp,
            &["warnings", "warn"],
            &[
                Value::string(
                    "cafile, capath and cadefault are deprecated, use a custom context instead.",
                ),
                dep_warn,
                Value::int(2),
            ],
        )?;
        if !context.is_none() {
            return Err(value_error(
                "You can't pass both context and any of cafile, capath, and cadefault",
            ));
        }
        let have_ssl = global(interp, "_have_ssl")?;
        if !truthy(interp, &have_ssl)? {
            return Err(value_error("SSL support not available"));
        }
        let purpose = super::support::global_path(interp, &["ssl", "Purpose", "SERVER_AUTH"])?;
        let ctx = call_global_kw(
            interp,
            &["ssl", "create_default_context"],
            &[purpose],
            &[("cafile", cafile), ("capath", capath)],
        )?;
        method(
            interp,
            &ctx,
            "set_alpn_protocols",
            &[Value::list(vec![Value::string("http/1.1")])],
        )?;
        let https_handler = call_global_kw(interp, &["HTTPSHandler"], &[], &[("context", ctx)])?;
        call_global(interp, &["build_opener"], &[https_handler])?
    } else if truthy(interp, &context)? {
        let have_ssl = global(interp, "_have_ssl")?;
        if !truthy(interp, &have_ssl)? {
            return Err(value_error("SSL support not available"));
        }
        let https_handler =
            call_global_kw(interp, &["HTTPSHandler"], &[], &[("context", context)])?;
        call_global(interp, &["build_opener"], &[https_handler])?
    } else if let Some(existing) = support::get_opener()? {
        existing
    } else {
        let built = call_global(interp, &["build_opener"], &[])?;
        support::set_opener(Some(built.clone()))?;
        built
    };

    method(interp, &opener, "open", &[url, data, timeout])
}

pub(super) fn install_opener(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_INSTALL_OPENER, args)?;
    let opener = b.take_or_none(0);
    let slot = if opener.is_none() { None } else { Some(opener) };
    let _ = interp;
    support::set_opener(slot)?;
    Ok(Value::none())
}

pub(super) fn urlretrieve(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_URLRETRIEVE, args)?;
    let url = b.take_or_none(0);
    let mut filename = b.take_or_none(1);
    let reporthook = b.take_or_none(2);
    let data = b.take_or_none(3);

    let split = call_global(interp, &["_splittype"], std::slice::from_ref(&url))?;
    let (url_type, path) = unpack2(interp, &split)?;

    let fp = call_global(interp, &["urlopen"], &[url, data])?;
    let mut size: i64 = -1;
    let mut read_bytes: i64 = 0;

    let body_result: Result<Option<Value>> = try_finally(
        interp,
        |interp| {
            let headers = method(interp, &fp, "info", &[])?;

            if eq_str(interp, &url_type, "file")? && falsy(interp, &filename)? {
                let norm = call_global(interp, &["os", "path", "normpath"], &[path])?;
                return Ok(Some(Value::tuple(vec![norm, headers])));
            }

            let tfp = if truthy(interp, &filename)? {
                call_builtin(interp, "open", &[filename.clone(), Value::string("wb")])?
            } else {
                let tmp = call_global_kw(
                    interp,
                    &["tempfile", "NamedTemporaryFile"],
                    &[],
                    &[("delete", Value::bool_(false))],
                )?;
                filename = attr(interp, &tmp, "name")?;
                let tempfiles = support::url_tempfiles()?;
                method(
                    interp,
                    &tempfiles,
                    "append",
                    std::slice::from_ref(&filename),
                )?;
                tmp
            };

            let result = Value::tuple(vec![filename.clone(), headers.clone()]);
            let _enter = method(interp, &tfp, "__enter__", &[])?;
            try_finally(
                interp,
                |interp| {
                    let bs: i64 = 1024 * 8;
                    let mut blocknum: i64 = 0;
                    if contains(interp, &Value::string("content-length"), &headers)? {
                        let cl_val = getitem(interp, &headers, Value::string("Content-Length"))?;
                        let cl_int = call_builtin(interp, "int", &[cl_val])?;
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
                    Ok(())
                },
                |interp| {
                    method(
                        interp,
                        &tfp,
                        "__exit__",
                        &[Value::none(), Value::none(), Value::none()],
                    )?;
                    Ok(())
                },
            )?;
            Ok(Some(result))
        },
        |interp| {
            method(interp, &fp, "close", &[])?;
            Ok(())
        },
    );

    let result = body_result?.unwrap_or_else(Value::none);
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

pub(super) fn urlcleanup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_URLCLEANUP, args)?;
    let tempfiles = support::url_tempfiles()?;
    let items = interp.collect_iterable(&tempfiles)?;
    for temp_file in items {
        let _ = try_except(
            interp,
            |interp| call_global(interp, &["os", "unlink"], std::slice::from_ref(&temp_file)),
            |_interp, exc| Ok(exc_is_builtin(exc, "OSError")),
            |_interp, _exc| Ok(Value::none()),
        )?;
    }
    // del _url_tempfiles[:]
    let _ = method(interp, &tempfiles, "clear", &[])?;
    if let Some(op) = support::get_opener()?
        && truthy(interp, &op)?
    {
        support::set_opener(None)?;
    }
    Ok(Value::none())
}

pub(super) fn request_host(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQUEST_HOST, args)?;
    let request = b.take_or_none(0);
    let url = attr(interp, &request, "full_url")?;
    let parsed = call_global(interp, &["urlparse"], &[url])?;
    let mut host = getitem(interp, &parsed, Value::int(1))?;
    if eq_str(interp, &host, "")? {
        host = method(
            interp,
            &request,
            "get_header",
            &[Value::string("Host"), Value::string("")],
        )?;
    }
    let cut_port_re = global(interp, "_cut_port_re")?;
    host = method(
        interp,
        &cut_port_re,
        "sub",
        &[Value::string(""), host, Value::int(1)],
    )?;
    method(interp, &host, "lower", &[])
}

pub(super) fn build_opener(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    // def build_opener(*handlers)
    for arg in args {
        if let Some(name) = &arg.name {
            return Err(type_error(format!(
                "build_opener() got an unexpected keyword argument '{name}'"
            )));
        }
    }
    let handlers: Vec<Value> = args.iter().map(|a| a.value.clone()).collect();

    let opener = call_global(interp, &["OpenerDirector"], &[])?;
    let mut default_classes: Vec<Value> = Vec::with_capacity(10);
    for name in [
        "ProxyHandler",
        "UnknownHandler",
        "HTTPHandler",
        "HTTPDefaultErrorHandler",
        "HTTPRedirectHandler",
        "FTPHandler",
        "FileHandler",
        "HTTPErrorProcessor",
        "DataHandler",
    ] {
        default_classes.push(global(interp, name)?);
    }
    let http_client = super::support::global_path(interp, &["http", "client"])?;
    if hasattr(interp, &http_client, "HTTPSConnection")? {
        default_classes.push(global(interp, "HTTPSHandler")?);
    }

    let mut skip: HashSet<usize> = HashSet::new();
    for (idx, klass) in default_classes.iter().enumerate() {
        for check in &handlers {
            if is_type(interp, check)? {
                if issubclass(interp, check, klass)? {
                    skip.insert(idx);
                }
            } else if isinstance(interp, check, klass)? {
                skip.insert(idx);
            }
        }
    }

    for (idx, klass) in default_classes.into_iter().enumerate() {
        if skip.contains(&idx) {
            continue;
        }
        let inst = call(interp, klass, &[])?;
        method(interp, &opener, "add_handler", &[inst])?;
    }

    for mut h in handlers {
        if is_type(interp, &h)? {
            h = call(interp, h, &[])?;
        }
        method(interp, &opener, "add_handler", &[h])?;
    }
    Ok(opener)
}

// ── Request ──────────────────────────────────────────────────────────────────

pub(super) fn req_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_INIT, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let data = b.take_or_none(2);
    let headers = b.take_or(3, || Value::dict(PyDict::default()));
    let origin_req_host = b.take_or_none(4);
    let unverifiable = b.take_or(5, || Value::bool_(false));
    let req_method = b.take_or_none(6);

    set_attr(interp, &this, "full_url", url)?;
    set_attr(interp, &this, "headers", Value::dict(PyDict::default()))?;
    set_attr(
        interp,
        &this,
        "unredirected_hdrs",
        Value::dict(PyDict::default()),
    )?;
    set_attr(interp, &this, "_data", Value::none())?;
    set_attr(interp, &this, "data", data)?;
    set_attr(interp, &this, "_tunnel_host", Value::none())?;

    let items_view = method(interp, &headers, "items", &[])?;
    let items = interp.collect_iterable(&items_view)?;
    for pair in items {
        let (k, v) = unpack2(interp, &pair)?;
        method(interp, &this, "add_header", &[k, v])?;
    }

    let origin = if origin_req_host.is_none() {
        call_global(interp, &["request_host"], std::slice::from_ref(&this))?
    } else {
        origin_req_host
    };
    set_attr(interp, &this, "origin_req_host", origin)?;
    set_attr(interp, &this, "unverifiable", unverifiable)?;
    if truthy(interp, &req_method)? {
        set_attr(interp, &this, "method", req_method)?;
    }
    Ok(Value::none())
}

pub(super) fn req_get_full_url_prop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    let fragment = attr(interp, &this, "fragment")?;
    let full = attr(interp, &this, "_full_url")?;
    if truthy(interp, &fragment)? {
        let full_s = str_of(interp, &full)?;
        let frag_s = str_of(interp, &fragment)?;
        let s = format!(
            "{}#{}",
            full_s.as_str().unwrap_or_default(),
            frag_s.as_str().unwrap_or_default()
        );
        return Ok(Value::string(s));
    }
    Ok(full)
}

pub(super) fn req_set_full_url_prop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SET_FULL_URL, args)?;
    let this = b.take_or_none(0);
    let url = b.take_or_none(1);
    let unwrapped = call_global(interp, &["unwrap"], &[url])?;
    let split = call_global(interp, &["_splittag"], &[unwrapped])?;
    let (base_url, fragment) = unpack2(interp, &split)?;
    set_attr(interp, &this, "_full_url", base_url)?;
    set_attr(interp, &this, "fragment", fragment)?;
    method(interp, &this, "_parse", &[])?;
    Ok(Value::none())
}

pub(super) fn req_del_full_url_prop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    set_attr(interp, &this, "_full_url", Value::none())?;
    set_attr(interp, &this, "fragment", Value::none())?;
    set_attr(interp, &this, "selector", Value::string(""))?;
    Ok(Value::none())
}

pub(super) fn req_get_data_prop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    attr(interp, &this, "_data")
}

pub(super) fn req_set_data_prop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SET_DATA, args)?;
    let this = b.take_or_none(0);
    let data = b.take_or_none(1);
    let old = attr(interp, &this, "_data")?;
    if compare(interp, &data, BinaryOp::Ne, &old)? {
        set_attr(interp, &this, "_data", data)?;
        let has_cl = method(
            interp,
            &this,
            "has_header",
            &[Value::string("Content-length")],
        )?;
        if truthy(interp, &has_cl)? {
            method(
                interp,
                &this,
                "remove_header",
                &[Value::string("Content-length")],
            )?;
        }
    }
    Ok(Value::none())
}

pub(super) fn req_del_data_prop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    set_attr(interp, &this, "data", Value::none())?;
    Ok(Value::none())
}

pub(super) fn req_parse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    let raw_url = attr(interp, &this, "_full_url")?;
    let split = call_global(interp, &["_splittype"], &[raw_url])?;
    let (scheme, rest) = unpack2(interp, &split)?;
    set_attr(interp, &this, "type", scheme.clone())?;
    if scheme.is_none() {
        let full = attr(interp, &this, "full_url")?;
        let r = repr_of(interp, &full)?;
        return Err(value_error(format!("unknown url type: {r}")));
    }
    let host_split = call_global(interp, &["_splithost"], &[rest])?;
    let (mut host, selector) = unpack2(interp, &host_split)?;
    if truthy(interp, &host)? {
        host = call_global(interp, &["unquote"], &[host])?;
    }
    set_attr(interp, &this, "host", host)?;
    set_attr(interp, &this, "selector", selector)?;
    Ok(Value::none())
}

pub(super) fn req_get_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    let data = attr(interp, &this, "data")?;
    let default_method = if data.is_none() { "GET" } else { "POST" };
    match getattr_opt(interp, &this, "method")? {
        Some(m) => Ok(m),
        None => Ok(Value::string(default_method)),
    }
}

pub(super) fn req_get_full_url(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    attr(interp, &this, "full_url")
}

pub(super) fn req_set_proxy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SET_PROXY, args)?;
    let this = b.take_or_none(0);
    let host = b.take_or_none(1);
    let scheme = b.take_or_none(2);

    let req_type = attr(interp, &this, "type")?;
    let tunnel = attr(interp, &this, "_tunnel_host")?;
    if eq_str(interp, &req_type, "https")? && falsy(interp, &tunnel)? {
        let cur_host = attr(interp, &this, "host")?;
        set_attr(interp, &this, "_tunnel_host", cur_host)?;
    } else {
        set_attr(interp, &this, "type", scheme)?;
        let full_url = attr(interp, &this, "full_url")?;
        set_attr(interp, &this, "selector", full_url)?;
    }
    set_attr(interp, &this, "host", host)?;
    Ok(Value::none())
}

pub(super) fn req_has_proxy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    let sel = attr(interp, &this, "selector")?;
    let full = attr(interp, &this, "full_url")?;
    Ok(Value::bool_(compare(interp, &sel, BinaryOp::Eq, &full)?))
}

pub(super) fn req_add_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_ADD_HEADER, args)?;
    let this = b.take_or_none(0);
    let key = b.take_or_none(1);
    let val = b.take_or_none(2);
    let headers = attr(interp, &this, "headers")?;
    let cap = method(interp, &key, "capitalize", &[])?;
    super::support::setitem(interp, &headers, cap, val)?;
    Ok(Value::none())
}

pub(super) fn req_add_unredirected_header(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_ADD_UNRED_HEADER, args)?;
    let this = b.take_or_none(0);
    let key = b.take_or_none(1);
    let val = b.take_or_none(2);
    let headers = attr(interp, &this, "unredirected_hdrs")?;
    let cap = method(interp, &key, "capitalize", &[])?;
    super::support::setitem(interp, &headers, cap, val)?;
    Ok(Value::none())
}

pub(super) fn req_has_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_HAS_HEADER, args)?;
    let this = b.take_or_none(0);
    let header_name = b.take_or_none(1);
    let headers = attr(interp, &this, "headers")?;
    if contains(interp, &header_name, &headers)? {
        return Ok(Value::bool_(true));
    }
    let unred = attr(interp, &this, "unredirected_hdrs")?;
    Ok(Value::bool_(contains(interp, &header_name, &unred)?))
}

pub(super) fn req_get_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_GET_HEADER, args)?;
    let this = b.take_or_none(0);
    let header_name = b.take_or_none(1);
    let default = b.take_or_none(2);
    let headers = attr(interp, &this, "headers")?;
    let unred = attr(interp, &this, "unredirected_hdrs")?;
    let fallback = method(interp, &unred, "get", &[header_name.clone(), default])?;
    method(interp, &headers, "get", &[header_name, fallback])
}

pub(super) fn req_remove_header(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_REMOVE_HEADER, args)?;
    let this = b.take_or_none(0);
    let header_name = b.take_or_none(1);
    let headers = attr(interp, &this, "headers")?;
    let unred = attr(interp, &this, "unredirected_hdrs")?;
    method(
        interp,
        &headers,
        "pop",
        &[header_name.clone(), Value::none()],
    )?;
    method(interp, &unred, "pop", &[header_name, Value::none()])?;
    Ok(Value::none())
}

pub(super) fn req_header_items(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_REQ_SELF, args)?;
    let this = b.take_or_none(0);
    let unred = attr(interp, &this, "unredirected_hdrs")?;
    let headers = attr(interp, &this, "headers")?;
    let merged = call_builtin(interp, "dict", &[unred])?;
    method(interp, &merged, "update", &[headers])?;
    let items_view = method(interp, &merged, "items", &[])?;
    call_builtin(interp, "list", &[items_view])
}

// ── OpenerDirector ───────────────────────────────────────────────────────────

pub(super) fn opener_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_OPENER_INIT, args)?;
    let this = b.take_or_none(0);
    let version = global(interp, "__version__")?;
    let client_version = percent_str(interp, "Python-urllib/%s", version)?;
    let addheaders = Value::list(vec![Value::tuple(vec![
        Value::string("User-agent"),
        client_version,
    ])]);
    set_attr(interp, &this, "addheaders", addheaders)?;
    set_attr(interp, &this, "handlers", Value::list(Vec::new()))?;
    set_attr(interp, &this, "handle_open", Value::dict(PyDict::default()))?;
    set_attr(
        interp,
        &this,
        "handle_error",
        Value::dict(PyDict::default()),
    )?;
    set_attr(
        interp,
        &this,
        "process_response",
        Value::dict(PyDict::default()),
    )?;
    set_attr(
        interp,
        &this,
        "process_request",
        Value::dict(PyDict::default()),
    )?;
    Ok(Value::none())
}

pub(super) fn opener_add_handler(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_OPENER_ADD_HANDLER, args)?;
    let this = b.take_or_none(0);
    let handler = b.take_or_none(1);

    if !hasattr(interp, &handler, "add_parent")? {
        let handler_type = call_builtin(interp, "type", std::slice::from_ref(&handler))?;
        let r = repr_of(interp, &handler_type)?;
        return Err(type_error(format!(
            "expected BaseHandler instance, got {r}"
        )));
    }

    let handle_error = attr(interp, &this, "handle_error")?;
    let handle_open = attr(interp, &this, "handle_open")?;
    let process_response = attr(interp, &this, "process_response")?;
    let process_request = attr(interp, &this, "process_request")?;

    let dir_list = call_builtin(interp, "dir", std::slice::from_ref(&handler))?;
    let meth_names = interp.collect_iterable(&dir_list)?;
    let mut added = false;

    for meth_val in meth_names {
        let Some(meth) = meth_val.as_str() else {
            continue;
        };
        if matches!(meth, "redirect_request" | "do_open" | "proxy_open") {
            continue;
        }
        let Some(i) = meth.find('_') else {
            continue;
        };
        let protocol = &meth[..i];
        let condition = &meth[i + 1..];

        let (kind_val, lookup) = if condition.starts_with("error") {
            let kind_str = match condition.find('_') {
                Some(rel) => &meth[i + 1 + rel + 1..],
                None => &meth[i + 1..],
            };
            let kind = match kind_str.parse::<i64>() {
                Ok(code) => Value::int(code),
                Err(_) => Value::string(kind_str),
            };
            let proto_key = Value::string(protocol);
            let sub = method(
                interp,
                &handle_error,
                "get",
                &[proto_key.clone(), Value::dict(PyDict::default())],
            )?;
            super::support::setitem(interp, &handle_error, proto_key, sub.clone())?;
            (kind, sub)
        } else if condition == "open" {
            (Value::string(protocol), handle_open.clone())
        } else if condition == "response" {
            (Value::string(protocol), process_response.clone())
        } else if condition == "request" {
            (Value::string(protocol), process_request.clone())
        } else {
            continue;
        };

        let handlers = method(
            interp,
            &lookup,
            "setdefault",
            &[kind_val, Value::list(Vec::new())],
        )?;
        if truthy(interp, &handlers)? {
            call_global(interp, &["bisect", "insort"], &[handlers, handler.clone()])?;
        } else {
            method(interp, &handlers, "append", std::slice::from_ref(&handler))?;
        }
        added = true;
    }

    if added {
        let all_handlers = attr(interp, &this, "handlers")?;
        call_global(
            interp,
            &["bisect", "insort"],
            &[all_handlers, handler.clone()],
        )?;
        method(interp, &handler, "add_parent", &[this])?;
    }

    Ok(Value::none())
}

pub(super) fn opener_close(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_OPENER_CLOSE, args)?;
    Ok(Value::none())
}

pub(super) fn opener_call_chain(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    // def _call_chain(self, chain, kind, meth_name, *args)
    for arg in args {
        if let Some(name) = &arg.name {
            return Err(type_error(format!(
                "OpenerDirector._call_chain() got an unexpected keyword argument '{name}'"
            )));
        }
    }
    if args.len() < 4 {
        return Err(type_error(format!(
            "OpenerDirector._call_chain() missing required positional arguments (got {})",
            args.len()
        )));
    }
    let chain = &args[1].value;
    let kind = &args[2].value;
    let meth_name_val = &args[3].value;
    let call_args: Vec<Value> = args[4..].iter().map(|a| a.value.clone()).collect();
    let meth_name = str_of(interp, meth_name_val)?;
    let meth_str = meth_name.as_str().unwrap_or_default().to_string();

    let handlers = method(
        interp,
        chain,
        "get",
        &[kind.clone(), Value::tuple(Vec::new())],
    )?;
    let items = interp.collect_iterable(&handlers)?;
    for handler in items {
        let func = attr(interp, &handler, &meth_str)?;
        let result = call(interp, func, &call_args)?;
        if !result.is_none() {
            return Ok(result);
        }
    }
    Ok(Value::none())
}

pub(super) fn opener_open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_OPENER_OPEN, args)?;
    let this = b.take_or_none(0);
    let fullurl = b.take_or_none(1);
    let data = b.take_or_none(2);
    let timeout = match b.take(3) {
        Some(t) => t,
        None => support::default_timeout()?,
    };

    let mut req = if is_str(interp, &fullurl)? {
        call_global(interp, &["Request"], &[fullurl, data.clone()])?
    } else {
        let r = fullurl;
        if !data.is_none() {
            set_attr(interp, &r, "data", data.clone())?;
        }
        r
    };

    set_attr(interp, &req, "timeout", timeout)?;
    let protocol = attr(interp, &req, "type")?;
    let proto_str = str_of(interp, &protocol)?;
    let proto_s = proto_str.as_str().unwrap_or_default().to_string();

    // pre-process request
    let req_meth_name = format!("{proto_s}_request");
    let process_request = attr(interp, &this, "process_request")?;
    let req_processors = method(
        interp,
        &process_request,
        "get",
        &[protocol.clone(), Value::list(Vec::new())],
    )?;
    for processor in interp.collect_iterable(&req_processors)? {
        let meth = attr(interp, &processor, &req_meth_name)?;
        req = call(interp, meth, &[req])?;
    }

    let audit_url = attr(interp, &req, "full_url")?;
    let audit_data = attr(interp, &req, "data")?;
    let audit_headers = attr(interp, &req, "headers")?;
    let audit_method = method(interp, &req, "get_method", &[])?;
    call_global(
        interp,
        &["sys", "audit"],
        &[
            Value::string("urllib.Request"),
            audit_url,
            audit_data,
            audit_headers,
            audit_method,
        ],
    )?;

    let mut response = method(interp, &this, "_open", &[req.clone(), data])?;

    // post-process response
    let resp_meth_name = format!("{proto_s}_response");
    let process_response = attr(interp, &this, "process_response")?;
    let resp_processors = method(
        interp,
        &process_response,
        "get",
        &[protocol, Value::list(Vec::new())],
    )?;
    for processor in interp.collect_iterable(&resp_processors)? {
        let meth = attr(interp, &processor, &resp_meth_name)?;
        response = call(interp, meth, &[req.clone(), response])?;
    }

    Ok(response)
}

pub(super) fn opener_under_open(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_OPENER_UNDER_OPEN, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let _data = b.take_or_none(2);

    let handle_open = attr(interp, &this, "handle_open")?;
    let result = method(
        interp,
        &this,
        "_call_chain",
        &[
            handle_open.clone(),
            Value::string("default"),
            Value::string("default_open"),
            req.clone(),
        ],
    )?;
    if truthy(interp, &result)? {
        return Ok(result);
    }

    let protocol = attr(interp, &req, "type")?;
    let proto_str = str_of(interp, &protocol)?;
    let proto_open = format!("{}_open", proto_str.as_str().unwrap_or_default());
    let result = method(
        interp,
        &this,
        "_call_chain",
        &[
            handle_open.clone(),
            protocol,
            Value::string(proto_open),
            req.clone(),
        ],
    )?;
    if truthy(interp, &result)? {
        return Ok(result);
    }

    method(
        interp,
        &this,
        "_call_chain",
        &[
            handle_open,
            Value::string("unknown"),
            Value::string("unknown_open"),
            req,
        ],
    )
}

pub(super) fn opener_error(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    // def error(self, proto, *args)
    for arg in args {
        if let Some(name) = &arg.name {
            return Err(type_error(format!(
                "OpenerDirector.error() got an unexpected keyword argument '{name}'"
            )));
        }
    }
    if args.len() < 2 {
        return Err(type_error(
            "OpenerDirector.error() missing required positional arguments".to_string(),
        ));
    }
    let this = &args[0].value;
    let mut proto = args[1].value.clone();
    let orig_args: Vec<Value> = args[2..].iter().map(|a| a.value.clone()).collect();

    let handle_error = attr(interp, this, "handle_error")?;
    let is_http = eq_str(interp, &proto, "http")? || eq_str(interp, &proto, "https")?;

    let (err_dict, meth_name) = if is_http {
        let dict = method(
            interp,
            &handle_error,
            "get",
            &[Value::string("http"), Value::dict(PyDict::default())],
        )?;
        proto = orig_args.get(2).cloned().ok_or_else(|| {
            crate::error::PyError::named("IndexError", "tuple index out of range")
        })?;
        let meth = percent_str(interp, "http_error_%s", proto.clone())?;
        (dict, meth)
    } else {
        let proto_s = str_of(interp, &proto)?;
        let meth = Value::string(format!("{}_error", proto_s.as_str().unwrap_or_default()));
        (handle_error, meth)
    };

    let mut call_args = Vec::with_capacity(3 + orig_args.len());
    call_args.push(err_dict.clone());
    call_args.push(proto);
    call_args.push(meth_name);
    call_args.extend(orig_args.iter().cloned());

    let call_chain = attr(interp, this, "_call_chain")?;
    let result = call_expanded(interp, call_chain.clone(), call_args, Vec::new())?;
    if truthy(interp, &result)? {
        return Ok(result);
    }

    if is_http {
        let mut default_args = Vec::with_capacity(3 + orig_args.len());
        default_args.push(err_dict);
        default_args.push(Value::string("default"));
        default_args.push(Value::string("http_error_default"));
        default_args.extend(orig_args);
        return call_expanded(interp, call_chain, default_args, Vec::new());
    }

    Ok(Value::none())
}

// ── BaseHandler ──────────────────────────────────────────────────────────────

pub(super) fn base_add_parent(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_BASE_ADD_PARENT, args)?;
    let this = b.take_or_none(0);
    let parent = b.take_or_none(1);
    set_attr(interp, &this, "parent", parent)?;
    Ok(Value::none())
}

pub(super) fn base_close(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_BASE_CLOSE, args)?;
    Ok(Value::none())
}

pub(super) fn base_lt(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_BASE_LT, args)?;
    let this = b.take_or_none(0);
    let other = b.take_or_none(1);
    if !hasattr(interp, &other, "handler_order")? {
        return Ok(Value::bool_(true));
    }
    let a = attr(interp, &this, "handler_order")?;
    let c = attr(interp, &other, "handler_order")?;
    Ok(Value::bool_(compare(interp, &a, BinaryOp::Lt, &c)?))
}
