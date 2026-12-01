//! Authentication managers, Basic/Digest auth handlers, and HTTP list parsers
//! for `urllib.request`.

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value};

use super::support::{
    self, attr, binary, builtin, call, call_builtin, call_expanded, call_global, compare, contains,
    eq_str, exc_is_builtin, falsy, getitem, hasattr, is_str, method, method_kw, percent_str,
    raise_global, repr_of, set_attr, setitem, sig, str_of, super_method, truthy, try_except,
    type_error, unpack2, value_error,
};

// ── Signatures ───────────────────────────────────────────────────────────────

const SIG_PM_INIT: Sig = sig("HTTPPasswordMgr.__init__", &["self"], 0);
const SIG_PM_ADD: Sig = sig(
    "HTTPPasswordMgr.add_password",
    &["self", "realm", "uri", "user", "passwd"],
    0,
);
const SIG_PM_FIND: Sig = sig(
    "HTTPPasswordMgr.find_user_password",
    &["self", "realm", "authuri"],
    0,
);
const SIG_PM_REDUCE: Sig = sig(
    "HTTPPasswordMgr.reduce_uri",
    &["self", "uri", "default_port"],
    1,
);
const SIG_PM_IS_SUBURI: Sig = sig("HTTPPasswordMgr.is_suburi", &["self", "base", "test"], 0);

const SIG_PM_PRIOR_ADD: Sig = sig(
    "HTTPPasswordMgrWithPriorAuth.add_password",
    &["self", "realm", "uri", "user", "passwd", "is_authenticated"],
    1,
);
const SIG_PM_PRIOR_UPDATE: Sig = sig(
    "HTTPPasswordMgrWithPriorAuth.update_authenticated",
    &["self", "uri", "is_authenticated"],
    1,
);
const SIG_PM_PRIOR_IS_AUTH: Sig = sig(
    "HTTPPasswordMgrWithPriorAuth.is_authenticated",
    &["self", "authuri"],
    0,
);

const SIG_BASIC_INIT: Sig = sig(
    "AbstractBasicAuthHandler.__init__",
    &["self", "password_mgr"],
    1,
);
const SIG_BASIC_PARSE_REALM: Sig = sig(
    "AbstractBasicAuthHandler._parse_realm",
    &["self", "header"],
    0,
);
const SIG_BASIC_AUTH_REQED: Sig = sig(
    "AbstractBasicAuthHandler.http_error_auth_reqed",
    &["self", "authreq", "host", "req", "headers"],
    0,
);
const SIG_BASIC_RETRY: Sig = sig(
    "AbstractBasicAuthHandler.retry_http_basic_auth",
    &["self", "host", "req", "realm"],
    0,
);
const SIG_BASIC_HTTP_REQ: Sig = sig("AbstractBasicAuthHandler.http_request", &["self", "req"], 0);
const SIG_BASIC_HTTP_RESP: Sig = sig(
    "AbstractBasicAuthHandler.http_response",
    &["self", "req", "response"],
    0,
);
const SIG_HTTP_ERROR_AUTH: Sig = sig(
    "http_error_401",
    &["self", "req", "fp", "code", "msg", "headers"],
    0,
);

const SIG_DIGEST_INIT: Sig = sig("AbstractDigestAuthHandler.__init__", &["self", "passwd"], 1);
const SIG_DIGEST_RESET: Sig = sig("AbstractDigestAuthHandler.reset_retry_count", &["self"], 0);
const SIG_DIGEST_AUTH_REQED: Sig = sig(
    "AbstractDigestAuthHandler.http_error_auth_reqed",
    &["self", "auth_header", "host", "req", "headers"],
    0,
);
const SIG_DIGEST_RETRY: Sig = sig(
    "AbstractDigestAuthHandler.retry_http_digest_auth",
    &["self", "req", "auth"],
    0,
);
const SIG_DIGEST_CNONCE: Sig = sig(
    "AbstractDigestAuthHandler.get_cnonce",
    &["self", "nonce"],
    0,
);
const SIG_DIGEST_GET_AUTH: Sig = sig(
    "AbstractDigestAuthHandler.get_authorization",
    &["self", "req", "chal"],
    0,
);
const SIG_DIGEST_GET_ALGO: Sig = sig(
    "AbstractDigestAuthHandler.get_algorithm_impls",
    &["self", "algorithm"],
    0,
);
const SIG_DIGEST_ENTITY: Sig = sig(
    "AbstractDigestAuthHandler.get_entity_digest",
    &["self", "data", "chal"],
    0,
);

const SIG_PARSE_KEQV: Sig = sig("parse_keqv_list", &["l"], 0);
const SIG_PARSE_HTTP_LIST: Sig = sig("parse_http_list", &["s"], 0);

// ── HTTPPasswordMgr family ───────────────────────────────────────────────────

pub(super) fn pm_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_INIT, args)?;
    let this = b.take_or_none(0);
    set_attr(interp, &this, "passwd", Value::dict(PyDict::default()))?;
    Ok(Value::none())
}

pub(super) fn pm_add_password(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_ADD, args)?;
    let this = b.take_or_none(0);
    let realm = b.take_or_none(1);
    let mut uri = b.take_or_none(2);
    let user = b.take_or_none(3);
    let passwd = b.take_or_none(4);

    if is_str(interp, &uri)? {
        uri = Value::list(vec![uri]);
    }
    let uris = interp.collect_iterable(&uri)?;
    let passwd_map = attr(interp, &this, "passwd")?;
    if !contains(interp, &realm, &passwd_map)? {
        setitem(
            interp,
            &passwd_map,
            realm.clone(),
            Value::dict(PyDict::default()),
        )?;
    }
    let realm_dict = getitem(interp, &passwd_map, realm)?;
    for default_port in [true, false] {
        let mut reduced = Vec::with_capacity(uris.len());
        for u in &uris {
            reduced.push(method(
                interp,
                &this,
                "reduce_uri",
                &[u.clone(), Value::bool_(default_port)],
            )?);
        }
        setitem(
            interp,
            &realm_dict,
            Value::tuple(reduced),
            Value::tuple(vec![user.clone(), passwd.clone()]),
        )?;
    }
    Ok(Value::none())
}

pub(super) fn pm_find_user_password(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_FIND, args)?;
    let this = b.take_or_none(0);
    let realm = b.take_or_none(1);
    let authuri = b.take_or_none(2);

    let passwd_map = attr(interp, &this, "passwd")?;
    let domains = method(
        interp,
        &passwd_map,
        "get",
        &[realm, Value::dict(PyDict::default())],
    )?;
    for default_port in [true, false] {
        let reduced_authuri = method(
            interp,
            &this,
            "reduce_uri",
            &[authuri.clone(), Value::bool_(default_port)],
        )?;
        let items_view = method(interp, &domains, "items", &[])?;
        for pair in interp.collect_iterable(&items_view)? {
            let (uris, authinfo) = unpack2(interp, &pair)?;
            for uri in interp.collect_iterable(&uris)? {
                let is_sub = method(interp, &this, "is_suburi", &[uri, reduced_authuri.clone()])?;
                if truthy(interp, &is_sub)? {
                    return Ok(authinfo);
                }
            }
        }
    }
    Ok(Value::tuple(vec![Value::none(), Value::none()]))
}

pub(super) fn pm_reduce_uri(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_REDUCE, args)?;
    let _this = b.take_or_none(0);
    let uri = b.take_or_none(1);
    let default_port = b.take_or(2, || Value::bool_(true));

    let parts = call_global(interp, &["urlsplit"], std::slice::from_ref(&uri))?;
    let p1 = getitem(interp, &parts, Value::int(1))?;
    let (scheme, mut authority, path) = if truthy(interp, &p1)? {
        let s = getitem(interp, &parts, Value::int(0))?;
        let p2 = getitem(interp, &parts, Value::int(2))?;
        let p = if truthy(interp, &p2)? {
            p2
        } else {
            Value::string("/")
        };
        (s, p1, p)
    } else {
        (Value::none(), uri, Value::string("/"))
    };

    let sp = call_global(interp, &["_splitport"], std::slice::from_ref(&authority))?;
    let (host, port) = unpack2(interp, &sp)?;
    if truthy(interp, &default_port)? && port.is_none() && !scheme.is_none() {
        let dport = if eq_str(interp, &scheme, "http")? {
            Some(80i64)
        } else if eq_str(interp, &scheme, "https")? {
            Some(443i64)
        } else {
            None
        };
        if let Some(dp) = dport {
            authority = percent_str(interp, "%s:%d", Value::tuple(vec![host, Value::int(dp)]))?;
        }
    }
    Ok(Value::tuple(vec![authority, path]))
}

pub(super) fn pm_is_suburi(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_IS_SUBURI, args)?;
    let _this = b.take_or_none(0);
    let base = b.take_or_none(1);
    let test = b.take_or_none(2);

    if compare(interp, &base, BinaryOp::Eq, &test)? {
        return Ok(Value::bool_(true));
    }
    let b0 = getitem(interp, &base, Value::int(0))?;
    let t0 = getitem(interp, &test, Value::int(0))?;
    if compare(interp, &b0, BinaryOp::Ne, &t0)? {
        return Ok(Value::bool_(false));
    }
    let mut prefix = getitem(interp, &base, Value::int(1))?;
    let prefix_s = str_of(interp, &prefix)?;
    if !prefix_s.as_str().unwrap_or_default().ends_with('/') {
        prefix = binary(interp, &prefix, BinaryOp::Add, &Value::string("/"))?;
    }
    let t1 = getitem(interp, &test, Value::int(1))?;
    method(interp, &t1, "startswith", &[prefix])
}

pub(super) fn pm_default_realm_find(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_FIND, args)?;
    let this = b.take_or_none(0);
    let realm = b.take_or_none(1);
    let authuri = b.take_or_none(2);

    let pm_find = super::support::global_path(interp, &["HTTPPasswordMgr", "find_user_password"])?;
    let pair = call(
        interp,
        pm_find.clone(),
        &[this.clone(), realm, authuri.clone()],
    )?;
    let (user, password) = unpack2(interp, &pair)?;
    if !user.is_none() {
        return Ok(Value::tuple(vec![user, password]));
    }
    call(interp, pm_find, &[this, Value::none(), authuri])
}

pub(super) fn pm_prior_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.is_empty() {
        return Err(type_error(
            "HTTPPasswordMgrWithPriorAuth.__init__() missing 1 required positional argument: 'self'"
                .to_string(),
        ));
    }
    let this = args[0].value.clone();
    set_attr(
        interp,
        &this,
        "authenticated",
        Value::dict(PyDict::default()),
    )?;
    let mut pos = Vec::new();
    let mut kw = Vec::new();
    for arg in &args[1..] {
        match &arg.name {
            Some(n) => kw.push((n.clone(), arg.value.clone())),
            None => pos.push(arg.value.clone()),
        }
    }
    let sup = super_method(interp, "HTTPPasswordMgrWithPriorAuth", &this, "__init__")?;
    call_expanded(interp, sup, pos, kw)?;
    Ok(Value::none())
}

pub(super) fn pm_prior_add_password(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_PRIOR_ADD, args)?;
    let this = b.take_or_none(0);
    let realm = b.take_or_none(1);
    let uri = b.take_or_none(2);
    let user = b.take_or_none(3);
    let passwd = b.take_or_none(4);
    let is_auth = b.take_or(5, || Value::bool_(false));

    method(
        interp,
        &this,
        "update_authenticated",
        &[uri.clone(), is_auth],
    )?;
    let sup_add = super_method(
        interp,
        "HTTPPasswordMgrWithPriorAuth",
        &this,
        "add_password",
    )?;
    if !realm.is_none() {
        call(
            interp,
            sup_add.clone(),
            &[Value::none(), uri.clone(), user.clone(), passwd.clone()],
        )?;
    }
    call(interp, sup_add, &[realm, uri, user, passwd])?;
    Ok(Value::none())
}

pub(super) fn pm_prior_update_authenticated(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_PRIOR_UPDATE, args)?;
    let this = b.take_or_none(0);
    let mut uri = b.take_or_none(1);
    let is_auth = b.take_or(2, || Value::bool_(false));

    if is_str(interp, &uri)? {
        uri = Value::list(vec![uri]);
    }
    let uris = interp.collect_iterable(&uri)?;
    let auth_map = attr(interp, &this, "authenticated")?;
    for default_port in [true, false] {
        for u in &uris {
            let reduced = method(
                interp,
                &this,
                "reduce_uri",
                &[u.clone(), Value::bool_(default_port)],
            )?;
            setitem(interp, &auth_map, reduced, is_auth.clone())?;
        }
    }
    Ok(Value::none())
}

pub(super) fn pm_prior_is_authenticated(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_PM_PRIOR_IS_AUTH, args)?;
    let this = b.take_or_none(0);
    let authuri = b.take_or_none(1);

    let auth_map = attr(interp, &this, "authenticated")?;
    for default_port in [true, false] {
        let reduced = method(
            interp,
            &this,
            "reduce_uri",
            &[authuri.clone(), Value::bool_(default_port)],
        )?;
        for uri in interp.collect_iterable(&auth_map)? {
            let is_sub = method(interp, &this, "is_suburi", &[uri.clone(), reduced.clone()])?;
            if truthy(interp, &is_sub)? {
                return getitem(interp, &auth_map, uri);
            }
        }
    }
    Ok(Value::none())
}

// ── AbstractBasicAuthHandler / HTTPBasicAuthHandler / ProxyBasicAuthHandler ──

pub(super) fn basic_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_BASIC_INIT, args)?;
    let this = b.take_or_none(0);
    let password_mgr = match b.take(1) {
        Some(pm) if !pm.is_none() => pm,
        _ => call_global(interp, &["HTTPPasswordMgr"], &[])?,
    };
    set_attr(interp, &this, "passwd", password_mgr.clone())?;
    let add_pw = attr(interp, &password_mgr, "add_password")?;
    set_attr(interp, &this, "add_password", add_pw)?;
    Ok(Value::none())
}

pub(super) fn basic_parse_realm(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_BASIC_PARSE_REALM, args)?;
    let _this = b.take_or_none(0);
    let header = b.take_or_none(1);

    let rx = super::support::global_path(interp, &["AbstractBasicAuthHandler", "rx"])?;
    let matches_iter = method(interp, &rx, "finditer", std::slice::from_ref(&header))?;
    let iter_cls = support::realm_iter_cls()?;
    call(interp, iter_cls, &[matches_iter, header])
}

pub(super) fn basic_http_error_auth_reqed(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_BASIC_AUTH_REQED, args)?;
    let this = b.take_or_none(0);
    let authreq = b.take_or_none(1);
    let host = b.take_or_none(2);
    let req = b.take_or_none(3);
    let headers = b.take_or_none(4);

    let hdr_list = method(interp, &headers, "get_all", &[authreq])?;
    if falsy(interp, &hdr_list)? {
        return Ok(Value::none());
    }

    let mut unsupported: Option<Value> = None;
    let mut last_scheme: Option<Value> = None;
    for header in interp.collect_iterable(&hdr_list)? {
        let realm_iter = method(interp, &this, "_parse_realm", &[header])?;
        for pair in interp.collect_iterable(&realm_iter)? {
            let (scheme, realm) = unpack2(interp, &pair)?;
            last_scheme = Some(scheme.clone());
            let low = method(interp, &scheme, "lower", &[])?;
            if !eq_str(interp, &low, "basic")? {
                unsupported = Some(scheme);
                continue;
            }
            if !realm.is_none() {
                return method(interp, &this, "retry_http_basic_auth", &[host, req, realm]);
            }
        }
    }

    if let Some(u) = unsupported {
        let reported = last_scheme.unwrap_or(u);
        let r = repr_of(interp, &reported)?;
        return Err(value_error(format!(
            "AbstractBasicAuthHandler does not support the following scheme: {r}"
        )));
    }
    Ok(Value::none())
}

pub(super) fn basic_retry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_BASIC_RETRY, args)?;
    let this = b.take_or_none(0);
    let host = b.take_or_none(1);
    let req = b.take_or_none(2);
    let realm = b.take_or_none(3);

    let passwd = attr(interp, &this, "passwd")?;
    let pair = method(interp, &passwd, "find_user_password", &[realm, host])?;
    let (user, pw) = unpack2(interp, &pair)?;
    if !pw.is_none() {
        let raw = percent_str(interp, "%s:%s", Value::tuple(vec![user, pw]))?;
        let raw_bytes = method(interp, &raw, "encode", &[])?;
        let b64 = call_global(interp, &["base64", "b64encode"], &[raw_bytes])?;
        let b64_str = method(interp, &b64, "decode", &[Value::string("ascii")])?;
        let auth = binary(interp, &Value::string("Basic "), BinaryOp::Add, &b64_str)?;
        let auth_header = attr(interp, &this, "auth_header")?;
        let existing = method(
            interp,
            &req,
            "get_header",
            &[auth_header.clone(), Value::none()],
        )?;
        if compare(interp, &existing, BinaryOp::Eq, &auth)? {
            return Ok(Value::none());
        }
        method(
            interp,
            &req,
            "add_unredirected_header",
            &[auth_header, auth],
        )?;
        let parent = attr(interp, &this, "parent")?;
        let timeout = attr(interp, &req, "timeout")?;
        return method_kw(interp, &parent, "open", &[req], &[("timeout", timeout)]);
    }
    Ok(Value::none())
}

pub(super) fn basic_http_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_BASIC_HTTP_REQ, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);

    let passwd = attr(interp, &this, "passwd")?;
    if !hasattr(interp, &passwd, "is_authenticated")? {
        return Ok(req);
    }
    let full_url = attr(interp, &req, "full_url")?;
    let is_auth = method(
        interp,
        &passwd,
        "is_authenticated",
        std::slice::from_ref(&full_url),
    )?;
    if falsy(interp, &is_auth)? {
        return Ok(req);
    }

    let has_auth = method(
        interp,
        &req,
        "has_header",
        &[Value::string("Authorization")],
    )?;
    if falsy(interp, &has_auth)? {
        let pair = method(
            interp,
            &passwd,
            "find_user_password",
            &[Value::none(), full_url],
        )?;
        let (user, pw) = unpack2(interp, &pair)?;
        let cred_str = format!(
            "{}:{}",
            str_of(interp, &user)?.as_str().unwrap_or_default(),
            str_of(interp, &pw)?.as_str().unwrap_or_default()
        );
        let cred_bytes = method(interp, &Value::string(cred_str), "encode", &[])?;
        let b64 = call_global(interp, &["base64", "standard_b64encode"], &[cred_bytes])?;
        let b64_str = method(interp, &b64, "decode", &[])?;
        let stripped = method(interp, &b64_str, "strip", &[])?;
        let auth_val = binary(interp, &Value::string("Basic "), BinaryOp::Add, &stripped)?;
        method(
            interp,
            &req,
            "add_unredirected_header",
            &[Value::string("Authorization"), auth_val],
        )?;
    }
    Ok(req)
}

pub(super) fn basic_http_response(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_BASIC_HTTP_RESP, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let response = b.take_or_none(2);

    let passwd = attr(interp, &this, "passwd")?;
    if hasattr(interp, &passwd, "is_authenticated")? {
        let code = attr(interp, &response, "code")?;
        let ok = compare(interp, &Value::int(200), BinaryOp::Le, &code)?
            && compare(interp, &code, BinaryOp::Lt, &Value::int(300))?;
        let full_url = attr(interp, &req, "full_url")?;
        method(
            interp,
            &passwd,
            "update_authenticated",
            &[full_url, Value::bool_(ok)],
        )?;
    }
    Ok(response)
}

pub(super) fn http_basic_error_401(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTP_ERROR_AUTH, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let headers = b.take_or_none(5);

    let url = attr(interp, &req, "full_url")?;
    method(
        interp,
        &this,
        "http_error_auth_reqed",
        &[Value::string("www-authenticate"), url, req, headers],
    )
}

pub(super) fn proxy_basic_error_407(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTP_ERROR_AUTH, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let headers = b.take_or_none(5);

    let authority = attr(interp, &req, "host")?;
    method(
        interp,
        &this,
        "http_error_auth_reqed",
        &[Value::string("proxy-authenticate"), authority, req, headers],
    )
}

// ── AbstractDigestAuthHandler / HTTPDigestAuthHandler / ProxyDigestAuthHandler

pub(super) fn digest_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIGEST_INIT, args)?;
    let this = b.take_or_none(0);
    let passwd = match b.take(1) {
        Some(pm) if !pm.is_none() => pm,
        _ => call_global(interp, &["HTTPPasswordMgr"], &[])?,
    };
    set_attr(interp, &this, "passwd", passwd.clone())?;
    let add_pw = attr(interp, &passwd, "add_password")?;
    set_attr(interp, &this, "add_password", add_pw)?;
    set_attr(interp, &this, "retried", Value::int(0))?;
    set_attr(interp, &this, "nonce_count", Value::int(0))?;
    set_attr(interp, &this, "last_nonce", Value::none())?;
    Ok(Value::none())
}

pub(super) fn digest_reset_retry_count(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_DIGEST_RESET, args)?;
    let this = b.take_or_none(0);
    set_attr(interp, &this, "retried", Value::int(0))?;
    Ok(Value::none())
}

pub(super) fn digest_http_error_auth_reqed(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_DIGEST_AUTH_REQED, args)?;
    let this = b.take_or_none(0);
    let auth_header = b.take_or_none(1);
    let _host = b.take_or_none(2);
    let req = b.take_or_none(3);
    let headers = b.take_or_none(4);

    let authreq = method(interp, &headers, "get", &[auth_header, Value::none()])?;
    let retried = attr(interp, &this, "retried")?;
    if compare(interp, &retried, BinaryOp::Gt, &Value::int(5))? {
        let url = attr(interp, &req, "full_url")?;
        return Err(raise_global(
            interp,
            "HTTPError",
            &[
                url,
                Value::int(401),
                Value::string("digest auth failed"),
                headers,
                Value::none(),
            ],
        ));
    }
    let next_retried = binary(interp, &retried, BinaryOp::Add, &Value::int(1))?;
    set_attr(interp, &this, "retried", next_retried)?;

    if truthy(interp, &authreq)? {
        let parts = method(interp, &authreq, "split", &[])?;
        let scheme = getitem(interp, &parts, Value::int(0))?;
        let low = method(interp, &scheme, "lower", &[])?;
        if eq_str(interp, &low, "digest")? {
            return method(interp, &this, "retry_http_digest_auth", &[req, authreq]);
        } else if !eq_str(interp, &low, "basic")? {
            let s = str_of(interp, &scheme)?;
            return Err(value_error(format!(
                "AbstractDigestAuthHandler does not support the following scheme: '{}'",
                s.as_str().unwrap_or_default()
            )));
        }
    }
    Ok(Value::none())
}

pub(super) fn digest_retry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIGEST_RETRY, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let auth = b.take_or_none(2);

    let split = method(interp, &auth, "split", &[Value::string(" "), Value::int(1)])?;
    let (_token, challenge) = unpack2(interp, &split)?;
    let raw_list = call_global(interp, &["parse_http_list"], &[challenge])?;
    let filtered = call_builtin(interp, "filter", &[Value::none(), raw_list])?;
    let chal = call_global(interp, &["parse_keqv_list"], &[filtered])?;

    let auth_resp = method(interp, &this, "get_authorization", &[req.clone(), chal])?;
    if truthy(interp, &auth_resp)? {
        let auth_val = percent_str(interp, "Digest %s", auth_resp)?;
        let req_headers = attr(interp, &req, "headers")?;
        let auth_header = attr(interp, &this, "auth_header")?;
        let existing = method(
            interp,
            &req_headers,
            "get",
            &[auth_header.clone(), Value::none()],
        )?;
        if compare(interp, &existing, BinaryOp::Eq, &auth_val)? {
            return Ok(Value::none());
        }
        method(
            interp,
            &req,
            "add_unredirected_header",
            &[auth_header, auth_val],
        )?;
        let parent = attr(interp, &this, "parent")?;
        let timeout = attr(interp, &req, "timeout")?;
        return method_kw(interp, &parent, "open", &[req], &[("timeout", timeout)]);
    }
    Ok(Value::none())
}

pub(super) fn digest_get_cnonce(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_DIGEST_CNONCE, args)?;
    let this = b.take_or_none(0);
    let nonce = b.take_or_none(1);

    let nc = attr(interp, &this, "nonce_count")?;
    let ctime = call_global(interp, &["time", "ctime"], &[])?;
    let s = percent_str(interp, "%s:%s:%s:", Value::tuple(vec![nc, nonce, ctime]))?;
    let enc = method(interp, &s, "encode", &[Value::string("ascii")])?;
    let rnd = call_global(interp, &["_randombytes"], &[Value::int(8)])?;
    let combined = binary(interp, &enc, BinaryOp::Add, &rnd)?;
    let hasher = call_global(interp, &["hashlib", "sha1"], &[combined])?;
    let dig = method(interp, &hasher, "hexdigest", &[])?;
    let dig_s = str_of(interp, &dig)?;
    let raw = dig_s.as_str().unwrap_or_default();
    let end = raw.len().min(16);
    Ok(Value::string(&raw[..end]))
}

pub(super) fn digest_get_authorization(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_DIGEST_GET_AUTH, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let chal = b.take_or_none(2);

    let fields = try_except(
        interp,
        |interp| {
            let realm = getitem(interp, &chal, Value::string("realm"))?;
            let nonce = getitem(interp, &chal, Value::string("nonce"))?;
            let qop = method(interp, &chal, "get", &[Value::string("qop")])?;
            let algorithm = method(
                interp,
                &chal,
                "get",
                &[Value::string("algorithm"), Value::string("MD5")],
            )?;
            let opaque = method(
                interp,
                &chal,
                "get",
                &[Value::string("opaque"), Value::none()],
            )?;
            Ok(Some((realm, nonce, qop, algorithm, opaque)))
        },
        |_interp, exc| Ok(exc_is_builtin(exc, "KeyError")),
        |_interp, _exc| Ok(None),
    )?;
    let Some((realm, nonce, qop, algorithm, opaque)) = fields else {
        return Ok(Value::none());
    };

    let impls = method(
        interp,
        &this,
        "get_algorithm_impls",
        std::slice::from_ref(&algorithm),
    )?;
    let (h_fn, kd_fn) = unpack2(interp, &impls)?;
    if h_fn.is_none() {
        return Ok(Value::none());
    }

    let passwd = attr(interp, &this, "passwd")?;
    let full_url = attr(interp, &req, "full_url")?;
    let cred = method(
        interp,
        &passwd,
        "find_user_password",
        &[realm.clone(), full_url],
    )?;
    let (user, pw) = unpack2(interp, &cred)?;
    if user.is_none() {
        return Ok(Value::none());
    }

    let req_data = attr(interp, &req, "data")?;
    let entdig = if !req_data.is_none() {
        method(interp, &this, "get_entity_digest", &[req_data, chal])?
    } else {
        Value::none()
    };

    let a1 = percent_str(
        interp,
        "%s:%s:%s",
        Value::tuple(vec![user.clone(), realm.clone(), pw]),
    )?;
    let req_method = method(interp, &req, "get_method", &[])?;
    let selector = attr(interp, &req, "selector")?;
    let a2 = percent_str(
        interp,
        "%s:%s",
        Value::tuple(vec![req_method, selector.clone()]),
    )?;

    let h_a1 = call(interp, h_fn.clone(), &[a1])?;
    let h_a2 = call(interp, h_fn, &[a2])?;

    let mut ncvalue = Value::none();
    let mut cnonce = Value::none();
    let respdig = if qop.is_none() {
        let arg2 = percent_str(interp, "%s:%s", Value::tuple(vec![nonce.clone(), h_a2]))?;
        call(interp, kd_fn, &[h_a1, arg2])?
    } else {
        let qop_parts = method(interp, &qop, "split", &[Value::string(",")])?;
        if contains(interp, &Value::string("auth"), &qop_parts)? {
            let last_nonce = attr(interp, &this, "last_nonce")?;
            if compare(interp, &nonce, BinaryOp::Eq, &last_nonce)? {
                let nc = attr(interp, &this, "nonce_count")?;
                let next = binary(interp, &nc, BinaryOp::Add, &Value::int(1))?;
                set_attr(interp, &this, "nonce_count", next)?;
            } else {
                set_attr(interp, &this, "nonce_count", Value::int(1))?;
                set_attr(interp, &this, "last_nonce", nonce.clone())?;
            }
            let nc = attr(interp, &this, "nonce_count")?;
            ncvalue = percent_str(interp, "%08x", nc)?;
            cnonce = method(interp, &this, "get_cnonce", std::slice::from_ref(&nonce))?;
            let noncebit = percent_str(
                interp,
                "%s:%s:%s:%s:%s",
                Value::tuple(vec![
                    nonce.clone(),
                    ncvalue.clone(),
                    cnonce.clone(),
                    Value::string("auth"),
                    h_a2,
                ]),
            )?;
            call(interp, kd_fn, &[h_a1, noncebit])?
        } else {
            let msg = percent_str(interp, "qop '%s' is not supported.", qop)?;
            return Err(raise_global(interp, "URLError", &[msg]));
        }
    };

    let base_val = percent_str(
        interp,
        "username=\"%s\", realm=\"%s\", nonce=\"%s\", uri=\"%s\", response=\"%s\"",
        Value::tuple(vec![user, realm, nonce, selector, respdig]),
    )?;
    let mut base = str_of(interp, &base_val)?
        .as_str()
        .unwrap_or_default()
        .to_string();
    if truthy(interp, &opaque)? {
        let s = percent_str(interp, ", opaque=\"%s\"", opaque)?;
        base.push_str(str_of(interp, &s)?.as_str().unwrap_or_default());
    }
    if truthy(interp, &entdig)? {
        let s = percent_str(interp, ", digest=\"%s\"", entdig)?;
        base.push_str(str_of(interp, &s)?.as_str().unwrap_or_default());
    }
    let alg_s = percent_str(interp, ", algorithm=\"%s\"", algorithm)?;
    base.push_str(str_of(interp, &alg_s)?.as_str().unwrap_or_default());
    if truthy(interp, &qop)? {
        let qop_s = percent_str(
            interp,
            ", qop=auth, nc=%s, cnonce=\"%s\"",
            Value::tuple(vec![ncvalue, cnonce]),
        )?;
        base.push_str(str_of(interp, &qop_s)?.as_str().unwrap_or_default());
    }
    Ok(Value::string(base))
}

pub(super) fn digest_get_algorithm_impls(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_DIGEST_GET_ALGO, args)?;
    let _this = b.take_or_none(0);
    let algorithm = b.take_or_none(1);

    let algo_name = if eq_str(interp, &algorithm, "MD5")? {
        "md5"
    } else if eq_str(interp, &algorithm, "SHA")? {
        "sha1"
    } else {
        let r = repr_of(interp, &algorithm)?;
        return Err(value_error(format!(
            "Unsupported digest authentication algorithm {r}"
        )));
    };

    let h_cls = support::digest_hash_cls()?;
    let kd_cls = support::digest_kd_cls()?;
    let h = call(interp, h_cls, &[Value::string(algo_name)])?;
    let kd = call(interp, kd_cls, std::slice::from_ref(&h))?;
    Ok(Value::tuple(vec![h, kd]))
}

pub(super) fn digest_get_entity_digest(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let _ = args::bind(&SIG_DIGEST_ENTITY, args)?;
    Ok(Value::none())
}

pub(super) fn http_digest_error_401(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTP_ERROR_AUTH, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let headers = b.take_or_none(5);

    let full_url = attr(interp, &req, "full_url")?;
    let parsed = call_global(interp, &["urlparse"], &[full_url])?;
    let host = getitem(interp, &parsed, Value::int(1))?;
    let retry = method(
        interp,
        &this,
        "http_error_auth_reqed",
        &[Value::string("www-authenticate"), host, req, headers],
    )?;
    method(interp, &this, "reset_retry_count", &[])?;
    Ok(retry)
}

pub(super) fn proxy_digest_error_407(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_HTTP_ERROR_AUTH, args)?;
    let this = b.take_or_none(0);
    let req = b.take_or_none(1);
    let headers = b.take_or_none(5);

    let host = attr(interp, &req, "host")?;
    let retry = method(
        interp,
        &this,
        "http_error_auth_reqed",
        &[Value::string("proxy-authenticate"), host, req, headers],
    )?;
    method(interp, &this, "reset_retry_count", &[])?;
    Ok(retry)
}

// ── parse_keqv_list / parse_http_list ────────────────────────────────────────

pub(super) fn parse_keqv_list(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PARSE_KEQV, args)?;
    let l = b.take_or_none(0);

    let parsed = Value::dict(PyDict::default());
    for elt in interp.collect_iterable(&l)? {
        let split = method(interp, &elt, "split", &[Value::string("="), Value::int(1)])?;
        let (k, v) = unpack2(interp, &split)?;
        let v_val = if let Some(vs) = v.as_str() {
            if vs.len() >= 2 && vs.starts_with('"') && vs.ends_with('"') {
                Value::string(&vs[1..vs.len() - 1])
            } else {
                v
            }
        } else {
            let first = getitem(interp, &v, Value::int(0))?;
            let last = getitem(interp, &v, Value::int(-1))?;
            if eq_str(interp, &first, "\"")? && eq_str(interp, &last, "\"")? {
                let sl = call_builtin(interp, "slice", &[Value::int(1), Value::int(-1)])?;
                getitem(interp, &v, sl)?
            } else {
                v
            }
        };
        setitem(interp, &parsed, k, v_val)?;
    }
    Ok(parsed)
}

pub(super) fn parse_http_list(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PARSE_HTTP_LIST, args)?;
    let s = b.take_or_none(0);

    let mut res: Vec<String> = Vec::new();
    let mut part = String::new();
    let mut escape = false;
    let mut quote = false;

    if let Some(text) = s.as_str() {
        for cur in text.chars() {
            if escape {
                part.push(cur);
                escape = false;
                continue;
            }
            if quote {
                if cur == '\\' {
                    escape = true;
                    continue;
                } else if cur == '"' {
                    quote = false;
                }
                part.push(cur);
                continue;
            }
            if cur == ',' {
                res.push(std::mem::take(&mut part));
                continue;
            }
            if cur == '"' {
                quote = true;
            }
            part.push(cur);
        }
    } else {
        for ch_val in interp.collect_iterable(&s)? {
            let ch_s = str_of(interp, &ch_val)?;
            let ch = ch_s.as_str().unwrap_or_default();
            if escape {
                part.push_str(ch);
                escape = false;
                continue;
            }
            if quote {
                if ch == "\\" {
                    escape = true;
                    continue;
                } else if ch == "\"" {
                    quote = false;
                }
                part.push_str(ch);
                continue;
            }
            if ch == "," {
                res.push(std::mem::take(&mut part));
                continue;
            }
            if ch == "\"" {
                quote = true;
            }
            part.push_str(ch);
        }
    }

    if !part.is_empty() {
        res.push(part);
    }

    let items = res.into_iter().map(|p| Value::string(p.trim())).collect();
    Ok(Value::list(items))
}

/// Helper used by `_RealmIterator.__next__` to emit `UserWarning` when unquoted.
pub(super) fn warn_unquoted_realm(interp: &mut Interpreter) -> Result<()> {
    let user_warning = builtin(interp, "UserWarning")?;
    call_global(
        interp,
        &["warnings", "warn"],
        &[
            Value::string("Basic Auth Realm was unquoted"),
            user_warning,
            Value::int(3),
        ],
    )?;
    Ok(())
}
