//! The CGI utilities (`_url_collapse_path`, `nobody_uid`, `executable`) and
//! the `def`s of `CGIHTTPRequestHandler` (`Lib/http/server.py`).
//!
//! `run_cgi` follows the source on both platforms: with `os.fork` it forks
//! and `execve`s the script, otherwise it runs it through
//! `subprocess.Popen`.  The string steps go through the Python objects
//! (`find`, slicing, `partition`, `split`, ...) so any `str` the instance or
//! a subclass supplies is handled as CPython would.

use crate::builtin_modules::threading::args::{Sig, bind, sig};
use crate::builtin_modules::threading::support::try_catch;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use crate::ast::BinaryOp;

use super::handler::send_error_status;
use super::support::{
    add, attr, call, call_builtin, call_global, chain_context, compare, contains, eq_str, getitem,
    global, global_path, in_values, len_of, lower, method, module, repr_of, set_attr, setitem,
    slice, status, str_of, truthy, try_except_pass, unpack, unpack2,
};

const URL_COLLAPSE_PATH: Sig = sig("_url_collapse_path", &["path"], 0);
const NOBODY_UID: Sig = sig("nobody_uid", &[], 0);
const EXECUTABLE: Sig = sig("executable", &["path"], 0);
const DO_POST: Sig = sig("CGIHTTPRequestHandler.do_POST", &["self"], 0);
const SEND_HEAD: Sig = sig("CGIHTTPRequestHandler.send_head", &["self"], 0);
const IS_CGI: Sig = sig("CGIHTTPRequestHandler.is_cgi", &["self"], 0);
const IS_EXECUTABLE: Sig = sig("CGIHTTPRequestHandler.is_executable", &["self", "path"], 0);
const IS_PYTHON: Sig = sig("CGIHTTPRequestHandler.is_python", &["self", "path"], 0);
const RUN_CGI: Sig = sig("CGIHTTPRequestHandler.run_cgi", &["self"], 0);

// ---------------------------------------------------------------------------
// Utilities for CGIHTTPRequestHandler
// ---------------------------------------------------------------------------

/// `text.find(sub[, start])`.
fn find(interp: &mut Interpreter, text: &Value, sub: &str, start: Option<Value>) -> Result<Value> {
    let mut pos = vec![Value::string(sub)];
    pos.extend(start);
    method(interp, text, "find", &pos)
}

/// `index > 0` / `index >= 0` for the result of `str.find`.
fn index_cmp(interp: &mut Interpreter, index: &Value, op: BinaryOp) -> Result<bool> {
    compare(interp, index, op, &Value::int(0))
}

/// `a, b, c = value.partition(sep)`.
fn partition(interp: &mut Interpreter, value: &Value, sep: &str) -> Result<(Value, Value)> {
    let parts = method(interp, value, "partition", &[Value::string(sep)])?;
    let mut parts = unpack(interp, &parts, 3)?.into_iter();
    let head = parts.next().unwrap_or_else(Value::none);
    parts.next();
    let tail = parts.next().unwrap_or_else(Value::none);
    Ok((head, tail))
}

/// `pop from empty list` (`head_parts.pop()` with more `..` than parts).
fn pop_empty() -> PyError {
    PyError::named("IndexError", "pop from empty list".to_string())
}

pub(super) fn url_collapse_path(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let path = bind(&URL_COLLAPSE_PATH, args)?.req(0);
    // Query component should not be involved.
    let (path, query) = partition(interp, &path, "?")?;
    let path = call_global(interp, &["urllib", "parse", "unquote"], &[path])?;

    // Similar to os.path.split(os.path.normpath(path)) but specific to URL
    // path semantics rather than local operating system semantics.
    let path_parts = method(interp, &path, "split", &[Value::string("/")])?;
    let mut path_parts = interp.collect_iterable(&path_parts)?;
    let mut head_parts: Vec<Value> = Vec::new();
    let last = path_parts.len().saturating_sub(1);
    for part in &path_parts[..last] {
        if eq_str(interp, part, "..")? {
            head_parts.pop().ok_or_else(pop_empty)?; // IndexError if more '..' than prior parts
        } else if truthy(interp, part)? && !eq_str(interp, part, ".")? {
            head_parts.push(part.clone());
        }
    }
    let mut tail_part = match path_parts.pop() {
        Some(tail) => {
            if truthy(interp, &tail)? {
                if eq_str(interp, &tail, "..")? {
                    head_parts.pop().ok_or_else(pop_empty)?;
                    Value::string("")
                } else if eq_str(interp, &tail, ".")? {
                    Value::string("")
                } else {
                    tail
                }
            } else {
                tail
            }
        }
        None => Value::string(""),
    };

    if truthy(interp, &query)? {
        tail_part = method(
            interp,
            &Value::string("?"),
            "join",
            &[Value::tuple(vec![tail_part, query])],
        )?;
    }

    let head = method(
        interp,
        &Value::string("/"),
        "join",
        &[Value::list(head_parts)],
    )?;
    let head = add(interp, &Value::string("/"), &head)?;
    method(
        interp,
        &Value::string("/"),
        "join",
        &[Value::tuple(vec![head, tail_part])],
    )
}

pub(super) fn nobody_uid(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&NOBODY_UID, args)?;
    let nobody = global(interp, "nobody")?;
    if truthy(interp, &nobody)? {
        return Ok(nobody);
    }
    let pwd = match try_catch(interp, |interp| interp.load_module("pwd"))? {
        Ok(pwd) => pwd,
        Err(caught) if caught.is("ImportError") => {
            caught.leave();
            return Ok(Value::int(-1));
        }
        Err(caught) => return Err(caught.reraise()),
    };
    let found = try_catch(interp, |interp| {
        let entry = method(interp, &pwd, "getpwnam", &[Value::string("nobody")])?;
        getitem(interp, &entry, Value::int(2))
    })?;
    let uid = match found {
        Ok(uid) => uid,
        Err(caught) if caught.is("KeyError") => caught.handle(interp, |interp, exc| {
            (|| {
                let entries = method(interp, &pwd, "getpwall", &[])?;
                let mut uids = Vec::new();
                for entry in interp.collect_iterable(&entries)? {
                    uids.push(getitem(interp, &entry, Value::int(2))?);
                }
                let highest = call_builtin(interp, "max", &[Value::list(uids)])?;
                add(interp, &Value::int(1), &highest)
            })()
            .map_err(|err| chain_context(interp, err, exc))
        })?,
        Err(caught) => return Err(caught.reraise()),
    };
    // global nobody
    module()?
        .borrow_mut()
        .insert_attr("nobody".to_string(), uid.clone());
    Ok(uid)
}

pub(super) fn executable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let path = bind(&EXECUTABLE, args)?.req(0);
    let x_ok = global_path(interp, &["os", "X_OK"])?;
    call_global(interp, &["os", "access"], &[path, x_ok])
}

// ---------------------------------------------------------------------------
// CGIHTTPRequestHandler
// ---------------------------------------------------------------------------

pub(super) fn do_post(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&DO_POST, args)?.req(0);
    let is_cgi = method(interp, &this, "is_cgi", &[])?;
    if truthy(interp, &is_cgi)? {
        method(interp, &this, "run_cgi", &[])?;
    } else {
        send_error_status(
            interp,
            &this,
            "NOT_IMPLEMENTED",
            Some(Value::string("Can only POST to CGI scripts")),
            None,
        )?;
    }
    Ok(Value::none())
}

pub(super) fn send_head(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&SEND_HEAD, args)?.req(0);
    let is_cgi = method(interp, &this, "is_cgi", &[])?;
    if truthy(interp, &is_cgi)? {
        method(interp, &this, "run_cgi", &[])
    } else {
        let base = global_path(interp, &["SimpleHTTPRequestHandler", "send_head"])?;
        call(interp, base, &[this])
    }
}

pub(super) fn is_cgi(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&IS_CGI, args)?.req(0);
    let request_path = attr(interp, &this, "path")?;
    let collapsed_path = call_global(interp, &["_url_collapse_path"], &[request_path])?;
    let mut dir_sep = find(interp, &collapsed_path, "/", Some(Value::int(1)))?;
    loop {
        if !index_cmp(interp, &dir_sep, BinaryOp::Gt)? {
            break;
        }
        let head = slice(interp, &collapsed_path, None, Some(dir_sep.clone()))?;
        let directories = attr(interp, &this, "cgi_directories")?;
        if contains(interp, &head, &directories)? {
            break;
        }
        let next = add(interp, &dir_sep, &Value::int(1))?;
        dir_sep = find(interp, &collapsed_path, "/", Some(next))?;
    }
    if index_cmp(interp, &dir_sep, BinaryOp::Gt)? {
        let head = slice(interp, &collapsed_path, None, Some(dir_sep.clone()))?;
        let after = add(interp, &dir_sep, &Value::int(1))?;
        let tail = slice(interp, &collapsed_path, Some(after), None)?;
        set_attr(interp, &this, "cgi_info", Value::tuple(vec![head, tail]))?;
        return Ok(Value::bool_(true));
    }
    Ok(Value::bool_(false))
}

pub(super) fn is_executable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&IS_EXECUTABLE, args)?;
    b.req(0);
    let path = b.req(1);
    call_global(interp, &["executable"], &[path])
}

pub(super) fn is_python(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&IS_PYTHON, args)?;
    b.req(0);
    let path = b.req(1);
    let split = call_global(interp, &["os", "path", "splitext"], &[path])?;
    let (_head, tail) = unpack2(interp, &split)?;
    let tail = lower(interp, &tail)?;
    let found = in_values(
        interp,
        &tail,
        &[Value::string(".py"), Value::string(".pyw")],
    )?;
    Ok(Value::bool_(found))
}

/// `self.send_error(HTTPStatus.<name>, "<prefix>(%r)" % scriptname)`.
fn script_error(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    prefix: &str,
    scriptname: &Value,
) -> Result<Value> {
    let text = format!("{prefix}({})", repr_of(interp, scriptname)?);
    send_error_status(interp, this, name, Some(Value::string(text)), None)?;
    Ok(Value::none())
}

/// `text + '/' + other`.
fn join_slash(interp: &mut Interpreter, text: &Value, other: &Value) -> Result<Value> {
    let head = add(interp, text, &Value::string("/"))?;
    add(interp, &head, other)
}

pub(super) fn run_cgi(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&RUN_CGI, args)?.req(0);
    let cgi_info = attr(interp, &this, "cgi_info")?;
    let (mut dir, mut rest) = unpack2(interp, &cgi_info)?;
    let path = join_slash(interp, &dir, &rest)?;
    let dir_len = len_of(interp, &dir)?;
    let start = add(interp, &dir_len, &Value::int(1))?;
    let mut i = find(interp, &path, "/", Some(start))?;
    while index_cmp(interp, &i, BinaryOp::Ge)? {
        let nextdir = slice(interp, &path, None, Some(i.clone()))?;
        let after = add(interp, &i, &Value::int(1))?;
        let nextrest = slice(interp, &path, Some(after), None)?;

        let scriptdir = method(
            interp,
            &this,
            "translate_path",
            std::slice::from_ref(&nextdir),
        )?;
        let is_dir = call_global(interp, &["os", "path", "isdir"], &[scriptdir])?;
        if truthy(interp, &is_dir)? {
            dir = nextdir;
            rest = nextrest;
            let dir_len = len_of(interp, &dir)?;
            let start = add(interp, &dir_len, &Value::int(1))?;
            i = find(interp, &path, "/", Some(start))?;
        } else {
            break;
        }
    }

    // find an explicit query string, if present.
    let (rest_path, query) = partition(interp, &rest, "?")?;
    rest = rest_path;

    // dissect the part after the directory name into a script name &
    // a possible additional path, to be stored in PATH_INFO.
    let i = find(interp, &rest, "/", None)?;
    let script;
    if index_cmp(interp, &i, BinaryOp::Ge)? {
        script = slice(interp, &rest, None, Some(i.clone()))?;
        rest = slice(interp, &rest, Some(i), None)?;
    } else {
        script = rest;
        rest = Value::string("");
    }

    let scriptname = join_slash(interp, &dir, &script)?;
    let scriptfile = method(
        interp,
        &this,
        "translate_path",
        std::slice::from_ref(&scriptname),
    )?;
    let exists = call_global(
        interp,
        &["os", "path", "exists"],
        std::slice::from_ref(&scriptfile),
    )?;
    if !truthy(interp, &exists)? {
        return script_error(
            interp,
            &this,
            "NOT_FOUND",
            "No such CGI script ",
            &scriptname,
        );
    }
    let is_file = call_global(
        interp,
        &["os", "path", "isfile"],
        std::slice::from_ref(&scriptfile),
    )?;
    if !truthy(interp, &is_file)? {
        return script_error(
            interp,
            &this,
            "FORBIDDEN",
            "CGI script is not a plain file ",
            &scriptname,
        );
    }
    let ispy = method(
        interp,
        &this,
        "is_python",
        std::slice::from_ref(&scriptname),
    )?;
    let have_fork = attr(interp, &this, "have_fork")?;
    if truthy(interp, &have_fork)? || !truthy(interp, &ispy)? {
        let runnable = method(
            interp,
            &this,
            "is_executable",
            std::slice::from_ref(&scriptfile),
        )?;
        if !truthy(interp, &runnable)? {
            return script_error(
                interp,
                &this,
                "FORBIDDEN",
                "CGI script is not executable ",
                &scriptname,
            );
        }
    }

    // Reference: http://hoohoo.ncsa.uiuc.edu/cgi/env.html
    // XXX Much of the following could be prepared ahead of time!
    let environ = global_path(interp, &["os", "environ"])?;
    let env = call_global(interp, &["copy", "deepcopy"], &[environ])?;
    let software = method(interp, &this, "version_string", &[])?;
    setitem(interp, &env, "SERVER_SOFTWARE", software)?;
    let server = attr(interp, &this, "server")?;
    let server_name = attr(interp, &server, "server_name")?;
    setitem(interp, &env, "SERVER_NAME", server_name)?;
    setitem(interp, &env, "GATEWAY_INTERFACE", Value::string("CGI/1.1"))?;
    let protocol = attr(interp, &this, "protocol_version")?;
    setitem(interp, &env, "SERVER_PROTOCOL", protocol)?;
    let server = attr(interp, &this, "server")?;
    let server_port = attr(interp, &server, "server_port")?;
    let server_port = str_of(interp, &server_port)?;
    setitem(interp, &env, "SERVER_PORT", server_port)?;
    let command = attr(interp, &this, "command")?;
    setitem(interp, &env, "REQUEST_METHOD", command)?;
    let uqrest = call_global(interp, &["urllib", "parse", "unquote"], &[rest])?;
    setitem(interp, &env, "PATH_INFO", uqrest.clone())?;
    let translated = method(interp, &this, "translate_path", &[uqrest])?;
    setitem(interp, &env, "PATH_TRANSLATED", translated)?;
    setitem(interp, &env, "SCRIPT_NAME", scriptname)?;
    setitem(interp, &env, "QUERY_STRING", query.clone())?;
    let client_address = attr(interp, &this, "client_address")?;
    let remote = getitem(interp, &client_address, Value::int(0))?;
    setitem(interp, &env, "REMOTE_ADDR", remote)?;
    let headers = attr(interp, &this, "headers")?;
    let authorization = method(interp, &headers, "get", &[Value::string("authorization")])?;
    if truthy(interp, &authorization)? {
        authorization_env(interp, &env, &authorization)?;
    }
    // XXX REMOTE_IDENT
    let headers = attr(interp, &this, "headers")?;
    let content_type = method(interp, &headers, "get", &[Value::string("content-type")])?;
    let content_type = if content_type.is_none() {
        let headers = attr(interp, &this, "headers")?;
        method(interp, &headers, "get_content_type", &[])?
    } else {
        let headers = attr(interp, &this, "headers")?;
        getitem(interp, &headers, Value::string("content-type"))?
    };
    setitem(interp, &env, "CONTENT_TYPE", content_type)?;
    let headers = attr(interp, &this, "headers")?;
    let length = method(interp, &headers, "get", &[Value::string("content-length")])?;
    if truthy(interp, &length)? {
        setitem(interp, &env, "CONTENT_LENGTH", length.clone())?;
    }
    let headers = attr(interp, &this, "headers")?;
    let referer = method(interp, &headers, "get", &[Value::string("referer")])?;
    if truthy(interp, &referer)? {
        setitem(interp, &env, "HTTP_REFERER", referer)?;
    }
    let headers = attr(interp, &this, "headers")?;
    let accept = method(
        interp,
        &headers,
        "get_all",
        &[Value::string("accept"), Value::tuple(Vec::new())],
    )?;
    let accept = method(interp, &Value::string(","), "join", &[accept])?;
    setitem(interp, &env, "HTTP_ACCEPT", accept)?;
    let headers = attr(interp, &this, "headers")?;
    let ua = method(interp, &headers, "get", &[Value::string("user-agent")])?;
    if truthy(interp, &ua)? {
        setitem(interp, &env, "HTTP_USER_AGENT", ua)?;
    }
    let headers = attr(interp, &this, "headers")?;
    let cookies = method(
        interp,
        &headers,
        "get_all",
        &[Value::string("cookie"), Value::list(Vec::new())],
    )?;
    let co = call_builtin(interp, "filter", &[Value::none(), cookies])?;
    let cookie_str = method(interp, &Value::string(", "), "join", &[co])?;
    if truthy(interp, &cookie_str)? {
        setitem(interp, &env, "HTTP_COOKIE", cookie_str)?;
    }
    // XXX Other HTTP_* headers
    // Since we're setting the env in the parent, provide empty
    // values to override previously set values
    for k in [
        "QUERY_STRING",
        "REMOTE_HOST",
        "CONTENT_LENGTH",
        "HTTP_USER_AGENT",
        "HTTP_COOKIE",
        "HTTP_REFERER",
    ] {
        method(
            interp,
            &env,
            "setdefault",
            &[Value::string(k), Value::string("")],
        )?;
    }

    let ok = status(interp, "OK")?;
    method(
        interp,
        &this,
        "send_response",
        &[ok, Value::string("Script output follows")],
    )?;
    method(interp, &this, "flush_headers", &[])?;

    let decoded_query = method(
        interp,
        &query,
        "replace",
        &[Value::string("+"), Value::string(" ")],
    )?;

    let have_fork = attr(interp, &this, "have_fork")?;
    if truthy(interp, &have_fork)? {
        run_forked(interp, &this, &script, &scriptfile, &decoded_query, &env)
    } else {
        run_subprocess(interp, &this, &scriptfile, &query, &length, &env)
    }
}

/// The `if authorization:` block of `run_cgi`.
fn authorization_env(interp: &mut Interpreter, env: &Value, authorization: &Value) -> Result<()> {
    let authorization = method(interp, authorization, "split", &[])?;
    let count = len_of(interp, &authorization)?;
    if !compare(interp, &count, BinaryOp::Eq, &Value::int(2))? {
        return Ok(());
    }
    // import base64, binascii
    let base64 = interp.load_module("base64")?;
    let binascii = interp.load_module("binascii")?;
    let auth_type = getitem(interp, &authorization, Value::int(0))?;
    setitem(interp, env, "AUTH_TYPE", auth_type)?;
    let scheme = getitem(interp, &authorization, Value::int(0))?;
    let scheme = lower(interp, &scheme)?;
    if !eq_str(interp, &scheme, "basic")? {
        return Ok(());
    }
    let decoded = try_catch(interp, |interp| {
        let credentials = getitem(interp, &authorization, Value::int(1))?;
        let credentials = method(interp, &credentials, "encode", &[Value::string("ascii")])?;
        let raw = method(interp, &base64, "decodebytes", &[credentials])?;
        method(interp, &raw, "decode", &[Value::string("ascii")])
    })?;
    let decoded = match decoded {
        Ok(decoded) => decoded,
        Err(caught) => {
            // except (binascii.Error, UnicodeError): pass
            let binascii_error = attr(interp, &binascii, "Error")?;
            if super::support::exc_is(&caught.exc, &binascii_error) || caught.is("UnicodeError") {
                caught.leave();
                return Ok(());
            }
            return Err(caught.reraise());
        }
    };
    let parts = method(interp, &decoded, "split", &[Value::string(":")])?;
    let count = len_of(interp, &parts)?;
    if compare(interp, &count, BinaryOp::Eq, &Value::int(2))? {
        let user = getitem(interp, &parts, Value::int(0))?;
        setitem(interp, env, "REMOTE_USER", user)?;
    }
    Ok(())
}

/// The `if self.have_fork:` branch of `run_cgi` (Unix: fork as we should).
fn run_forked(
    interp: &mut Interpreter,
    this: &Value,
    script: &Value,
    scriptfile: &Value,
    decoded_query: &Value,
    env: &Value,
) -> Result<Value> {
    let mut cgi_args = vec![script.clone()];
    if !contains(interp, &Value::string("="), decoded_query)? {
        cgi_args.push(decoded_query.clone());
    }
    let args_list = Value::list(cgi_args);
    let nobody = call_global(interp, &["nobody_uid"], &[])?;
    let wfile = attr(interp, this, "wfile")?;
    method(interp, &wfile, "flush", &[])?; // Always flush before forking
    let pid = call_global(interp, &["os", "fork"], &[])?;
    if !eq_int(interp, &pid, 0)? {
        // Parent
        let waited = call_global(interp, &["os", "waitpid"], &[pid, Value::int(0)])?;
        let (_pid, sts) = unpack2(interp, &waited)?;
        // throw away additional data [see bug #427345]
        loop {
            let rfile = attr(interp, this, "rfile")?;
            let ready = call_global(
                interp,
                &["select", "select"],
                &[
                    Value::list(vec![rfile]),
                    Value::list(Vec::new()),
                    Value::list(Vec::new()),
                    Value::int(0),
                ],
            )?;
            let readable = getitem(interp, &ready, Value::int(0))?;
            if !truthy(interp, &readable)? {
                break;
            }
            let rfile = attr(interp, this, "rfile")?;
            let byte = method(interp, &rfile, "read", &[Value::int(1)])?;
            if !truthy(interp, &byte)? {
                break;
            }
        }
        let exitcode = call_global(interp, &["os", "waitstatus_to_exitcode"], &[sts])?;
        if truthy(interp, &exitcode)? {
            let code = str_of(interp, &exitcode)?;
            let message = add(interp, &Value::string("CGI script exit code "), &code)?;
            method(interp, this, "log_error", &[message])?;
        }
        return Ok(Value::none());
    }
    // Child
    let attempt = try_catch(interp, |interp| {
        try_except_pass(interp, &["OSError"], |interp| {
            call_global(interp, &["os", "setuid"], &[nobody])
        })?;
        let rfile = attr(interp, this, "rfile")?;
        let fd = method(interp, &rfile, "fileno", &[])?;
        call_global(interp, &["os", "dup2"], &[fd, Value::int(0)])?;
        let wfile = attr(interp, this, "wfile")?;
        let fd = method(interp, &wfile, "fileno", &[])?;
        call_global(interp, &["os", "dup2"], &[fd, Value::int(1)])?;
        call_global(
            interp,
            &["os", "execve"],
            &[scriptfile.clone(), args_list, env.clone()],
        )
    })?;
    if let Err(caught) = attempt {
        return Err(caught.handle_then_reraise(interp, |interp, exc| {
            (|| {
                let server = attr(interp, this, "server")?;
                let request = attr(interp, this, "request")?;
                let client_address = attr(interp, this, "client_address")?;
                method(interp, &server, "handle_error", &[request, client_address])?;
                call_global(interp, &["os", "_exit"], &[Value::int(127)])?;
                Ok(())
            })()
            .map_err(|err| chain_context(interp, err, exc))
        }));
    }
    Ok(Value::none())
}

/// `value != 0` for a pid.
fn eq_int(interp: &mut Interpreter, value: &Value, n: i64) -> Result<bool> {
    if let ValueKind::Int(v) = value.kind() {
        return Ok(v == n);
    }
    compare(interp, value, BinaryOp::Eq, &Value::int(n))
}

/// The `else:` branch of `run_cgi` (Non-Unix -- use subprocess).
fn run_subprocess(
    interp: &mut Interpreter,
    this: &Value,
    scriptfile: &Value,
    query: &Value,
    length: &Value,
    env: &Value,
) -> Result<Value> {
    let subprocess = interp.load_module("subprocess")?;
    let mut cmdline = vec![scriptfile.clone()];
    let ispy = method(interp, this, "is_python", std::slice::from_ref(scriptfile))?;
    if truthy(interp, &ispy)? {
        let mut interp_path = global_path(interp, &["sys", "executable"])?;
        let lowered = lower(interp, &interp_path)?;
        if super::support::affix(interp, &lowered, "endswith", "w.exe")? {
            // On Windows, use python.exe, not pythonw.exe
            let head = slice(interp, &interp_path, None, Some(Value::int(-5)))?;
            let tail = slice(interp, &interp_path, Some(Value::int(-4)), None)?;
            interp_path = add(interp, &head, &tail)?;
        }
        cmdline = vec![interp_path, Value::string("-u"), scriptfile.clone()];
    }
    let cmdline_list = Value::list(cmdline);
    if !contains(interp, &Value::string("="), query)? {
        method(interp, &cmdline_list, "append", std::slice::from_ref(query))?;
    }
    let rendered = method(
        interp,
        &subprocess,
        "list2cmdline",
        std::slice::from_ref(&cmdline_list),
    )?;
    method(
        interp,
        this,
        "log_message",
        &[Value::string("command: %s"), rendered],
    )?;
    let nbytes = try_except_pass(interp, &["TypeError", "ValueError"], |interp| {
        call_builtin(interp, "int", std::slice::from_ref(length))
    })?
    .unwrap_or_else(|| Value::int(0));
    let pipe = attr(interp, &subprocess, "PIPE")?;
    let popen = attr(interp, &subprocess, "Popen")?;
    let p = super::support::call_kw(
        interp,
        popen,
        &[cmdline_list],
        &[
            ("stdin", pipe.clone()),
            ("stdout", pipe.clone()),
            ("stderr", pipe),
            ("env", env.clone()),
        ],
    )?;
    let command = attr(interp, this, "command")?;
    let command = lower(interp, &command)?;
    let data = if eq_str(interp, &command, "post")?
        && compare(interp, &nbytes, BinaryOp::Gt, &Value::int(0))?
    {
        let rfile = attr(interp, this, "rfile")?;
        method(interp, &rfile, "read", &[nbytes])?
    } else {
        Value::none()
    };
    // throw away additional data [see bug #427345]
    loop {
        let rfile = attr(interp, this, "rfile")?;
        let sock = attr(interp, &rfile, "_sock")?;
        let ready = call_global(
            interp,
            &["select", "select"],
            &[
                Value::list(vec![sock]),
                Value::list(Vec::new()),
                Value::list(Vec::new()),
                Value::int(0),
            ],
        )?;
        let readable = getitem(interp, &ready, Value::int(0))?;
        if !truthy(interp, &readable)? {
            break;
        }
        let rfile = attr(interp, this, "rfile")?;
        let sock = attr(interp, &rfile, "_sock")?;
        let byte = method(interp, &sock, "recv", &[Value::int(1)])?;
        if !truthy(interp, &byte)? {
            break;
        }
    }
    let outputs = method(interp, &p, "communicate", &[data])?;
    let (stdout, stderr) = unpack2(interp, &outputs)?;
    let wfile = attr(interp, this, "wfile")?;
    method(interp, &wfile, "write", &[stdout])?;
    if truthy(interp, &stderr)? {
        method(interp, this, "log_error", &[Value::string("%s"), stderr])?;
    }
    let p_stderr = attr(interp, &p, "stderr")?;
    method(interp, &p_stderr, "close", &[])?;
    let p_stdout = attr(interp, &p, "stdout")?;
    method(interp, &p_stdout, "close", &[])?;
    let status_code = attr(interp, &p, "returncode")?;
    if truthy(interp, &status_code)? {
        method(
            interp,
            this,
            "log_error",
            &[Value::string("CGI script exit status %#x"), status_code],
        )?;
    } else {
        method(
            interp,
            this,
            "log_message",
            &[Value::string("CGI script exited OK")],
        )?;
    }
    Ok(Value::none())
}
