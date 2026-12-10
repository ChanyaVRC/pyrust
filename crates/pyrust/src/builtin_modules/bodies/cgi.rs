// `cgi` module — 100% native-Rust CPython 3.12.3 implementation (PEP 594, #3995).
//
// Emits CPython 3.12.3's `DeprecationWarning` on import:
//   "'cgi' is deprecated and slated for removal in Python 3.13"
//
// Implements `FieldStorage`, `MiniFieldStorage`, `parse`, `parse_multipart`,
// `parse_header`, `_parseparam`, `valid_boundary`, `test`, `print_exception`,
// `print_environ`, `print_form`, `print_directory`, `print_arguments`,
// `print_environ_usage`, and the logging helpers (`initlog`, `dolog`, `nolog`,
// `closelog`, `logfile`, `logfp`, `log`, `maxlen`).
//
// Reference: <https://docs.python.org/3.12/library/cgi.html>

use std::cell::{Cell, RefCell};
use std::rc::Rc;

thread_local! {
    static IN_CGI_CLI_MAIN: Cell<bool> = const { Cell::new(false) };
}

struct CgiCliMainGuard(bool);

impl CgiCliMainGuard {
    fn enter() -> Self {
        let prev = IN_CGI_CLI_MAIN.with(|flag| flag.replace(true));
        Self(prev)
    }
}

impl Drop for CgiCliMainGuard {
    fn drop(&mut self) {
        IN_CGI_CLI_MAIN.with(|flag| flag.set(self.0));
    }
}

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{PyDict, PyModule, Value, ValueKind};

const CGI_DOC: &str = "Support module for CGI (Common Gateway Interface) scripts.\n\n\
This module defines a number of utilities for use by CGI scripts\n\
written in Python.\n\n\
The global variable maxlen can be set to an integer indicating the maximum size\n\
of a POST request. POST requests larger than this size will result in a\n\
ValueError being raised during parsing. The default value of this variable is 0,\n\
meaning the request size is unlimited.\n";

const ENVIRON_USAGE: &str = "\n\
<H3>These environment variables could have been set:</H3>\n\
<UL>\n\
<LI>AUTH_TYPE\n\
<LI>CONTENT_LENGTH\n\
<LI>CONTENT_TYPE\n\
<LI>DATE_GMT\n\
<LI>DATE_LOCAL\n\
<LI>DOCUMENT_NAME\n\
<LI>DOCUMENT_ROOT\n\
<LI>DOCUMENT_URI\n\
<LI>GATEWAY_INTERFACE\n\
<LI>LAST_MODIFIED\n\
<LI>PATH\n\
<LI>PATH_INFO\n\
<LI>PATH_TRANSLATED\n\
<LI>QUERY_STRING\n\
<LI>REMOTE_ADDR\n\
<LI>REMOTE_HOST\n\
<LI>REMOTE_IDENT\n\
<LI>REMOTE_USER\n\
<LI>REQUEST_METHOD\n\
<LI>SCRIPT_NAME\n\
<LI>SERVER_NAME\n\
<LI>SERVER_PORT\n\
<LI>SERVER_PROTOCOL\n\
<LI>SERVER_ROOT\n\
<LI>SERVER_SOFTWARE\n\
</UL>\n\
In addition, HTTP headers sent by the server may be passed in the\n\
environment as well.  Here are some common variable names:\n\
<UL>\n\
<LI>HTTP_ACCEPT\n\
<LI>HTTP_CONNECTION\n\
<LI>HTTP_HOST\n\
<LI>HTTP_PRAGMA\n\
<LI>HTTP_REFERER\n\
<LI>HTTP_USER_AGENT\n\
</UL>\n";

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_CLOSELOG: Sig = sig("closelog", &[], 0);
const SIG_PARSE: Sig = sig(
    "parse",
    &[
        "fp",
        "environ",
        "keep_blank_values",
        "strict_parsing",
        "separator",
    ],
    5,
);
const SIG_PARSE_MULTIPART: Sig = sig(
    "parse_multipart",
    &["fp", "pdict", "encoding", "errors", "separator"],
    3,
);
const SIG_PARSEPARAM: Sig = sig("_parseparam", &["s"], 0);
const SIG_PARSE_HEADER: Sig = sig("parse_header", &["line"], 0);
const SIG_VALID_BOUNDARY: Sig = sig("valid_boundary", &["s"], 0);
const SIG_TEST: Sig = sig("test", &["environ"], 1);
const SIG_PRINT_EXCEPTION: Sig = sig("print_exception", &["type", "value", "tb", "limit"], 4);
const SIG_PRINT_ENVIRON: Sig = sig("print_environ", &["environ"], 1);
const SIG_PRINT_FORM: Sig = sig("print_form", &["form"], 0);
const SIG_PRINT_DIRECTORY: Sig = sig("print_directory", &[], 0);
const SIG_PRINT_ARGUMENTS: Sig = sig("print_arguments", &[], 0);
const SIG_PRINT_ENVIRON_USAGE: Sig = sig("print_environ_usage", &[], 0);

const SIG_MINI_INIT: Sig = sig("MiniFieldStorage.__init__", &["self", "name", "value"], 0);
const SIG_MINI_REPR: Sig = sig("MiniFieldStorage.__repr__", &["self"], 0);

const SIG_FS_INIT: Sig = sig(
    "FieldStorage.__init__",
    &[
        "self",
        "fp",
        "headers",
        "outerboundary",
        "environ",
        "keep_blank_values",
        "strict_parsing",
        "limit",
        "encoding",
        "errors",
        "max_num_fields",
        "separator",
    ],
    11,
);
const SIG_FS_SELF: Sig = sig("FieldStorage", &["self"], 0);
const SIG_FS_GETATTR: Sig = sig("FieldStorage.__getattr__", &["self", "name"], 0);
const SIG_FS_GETITEM: Sig = sig("FieldStorage.__getitem__", &["self", "key"], 0);
const SIG_FS_GETVALUE: Sig = sig("FieldStorage.getvalue", &["self", "key", "default"], 1);
const SIG_FS_GETFIRST: Sig = sig("FieldStorage.getfirst", &["self", "key", "default"], 1);
const SIG_FS_GETLIST: Sig = sig("FieldStorage.getlist", &["self", "key"], 0);
const SIG_FS_CONTAINS: Sig = sig("FieldStorage.__contains__", &["self", "key"], 0);
const SIG_FS_READ_MULTI: Sig = sig(
    "FieldStorage.read_multi",
    &["self", "environ", "keep_blank_values", "strict_parsing"],
    0,
);
const SIG_FS_WRITE: Sig = sig("FieldStorage._FieldStorage__write", &["self", "line"], 0);

// ---------------------------------------------------------------------------
// Interpreter plumbing
// ---------------------------------------------------------------------------

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some((*name).to_string()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &expanded)
}

fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    call_kw(interp, callee, pos, &[])
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, pos)
}

fn call_method_kw(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_kw(interp, callee, pos, kw)
}

fn builtin(interp: &mut Interpreter, name: &'static str, pos: &[Value]) -> Result<Value> {
    call_pos(interp, Value::builtin_function(name), pos)
}

fn cgi_mod(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("cgi")
}

fn cgi_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = cgi_mod(interp)?;
    interp.get_attr(&m, name)
}

fn set_cgi_attr(interp: &mut Interpreter, name: &str, value: Value) -> Result<()> {
    let m = cgi_mod(interp)?;
    interp.assign_attr(m, name, value)
}

fn dep(interp: &mut Interpreter, name: &str) -> Result<Value> {
    if let Ok(module) = interp.load_module("cgi")
        && let Ok(val) = interp.get_attr(&module, name)
    {
        return Ok(val);
    }
    interp.load_module(name)
}

fn default_environ(interp: &mut Interpreter) -> Result<Value> {
    let os_mod = dep(interp, "os")?;
    interp.get_attr(&os_mod, "environ")
}

fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let res = interp.eval_in(container.clone(), item.clone())?;
    truthy(interp, &res)
}

fn getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    interp.eval_index(obj, key)
}

fn setitem(interp: &mut Interpreter, obj: &Value, key: Value, val: Value) -> Result<()> {
    call_method(interp, obj, "__setitem__", &[key, val])?;
    Ok(())
}

fn delitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<()> {
    call_method(interp, obj, "__delitem__", &[key])?;
    Ok(())
}

fn hasattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = builtin(interp, "hasattr", &[obj.clone(), Value::string(name)])?;
    truthy(interp, &v)
}

fn isinstance(interp: &mut Interpreter, obj: &Value, cls: Value) -> Result<bool> {
    let v = builtin(interp, "isinstance", &[obj.clone(), cls])?;
    truthy(interp, &v)
}

fn values_equal(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let r = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &r)
}

fn py_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if let Some(s) = val.as_str() {
        return Ok(s.to_string());
    }
    let s = builtin(interp, "str", std::slice::from_ref(val))?;
    Ok(s.as_str().unwrap_or_default().to_string())
}

fn py_int(interp: &mut Interpreter, val: &Value) -> Result<i64> {
    let v = builtin(interp, "int", std::slice::from_ref(val))?;
    match v.kind() {
        ValueKind::Int(i) => Ok(i),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        _ => Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        )),
    }
}

fn py_print(interp: &mut Interpreter, pos: &[Value], kw: &[(&str, Value)]) -> Result<()> {
    call_kw(interp, Value::builtin_function("print"), pos, kw)?;
    Ok(())
}

fn html_escape(interp: &mut Interpreter, text: &str) -> Result<String> {
    let html_mod = dep(interp, "html")?;
    let escaped = call_method(interp, &html_mod, "escape", &[Value::string(text)])?;
    py_str(interp, &escaped)
}

fn try_swallow<T>(
    f: impl FnOnce() -> Result<T>,
    swallow: impl FnOnce(&PyError) -> bool,
) -> Result<std::result::Result<T, PyError>> {
    let saved = pyrust_core::clone_captured_error_frames();
    match f() {
        Ok(value) => Ok(Ok(value)),
        Err(err) if swallow(&err) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(Err(err))
        }
        Err(err) => Err(err),
    }
}

fn check_maxlen(interp: &mut Interpreter, clen: i64) -> Result<()> {
    let maxlen_val = cgi_attr(interp, "maxlen")?;
    if truthy(interp, &maxlen_val)? {
        let exceeded = interp.eval_binary(Value::int(clen), BinaryOp::Gt, maxlen_val)?;
        if truthy(interp, &exceeded)? {
            return Err(PyError::named(
                "ValueError",
                "Maximum content length exceeded",
            ));
        }
    }
    Ok(())
}

fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some(&first) = bytes.first() {
        if matches!(first, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    trim_ascii_whitespace_end(bytes)
}

fn trim_ascii_whitespace_end(mut bytes: &[u8]) -> &[u8] {
    while let Some(&last) = bytes.last() {
        if matches!(last, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

fn expect_bytes(val: &Value, fp: &Value, interp: &mut Interpreter) -> Result<Vec<u8>> {
    match val.kind() {
        ValueKind::Bytes(b) => Ok(b.as_ref().to_vec()),
        _ => {
            let fp_str = py_str(interp, fp)?;
            Err(PyError::named(
                "ValueError",
                format!(
                    "{fp_str} should return bytes, got {}",
                    value_type_name_str(val)
                ),
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Header parsing (_parseparam & parse_header)
// ---------------------------------------------------------------------------

fn parseparam_vec(input: &str) -> Vec<String> {
    let mut s = input;
    let mut out = Vec::new();
    while s.starts_with(';') {
        s = &s[1..];
        let mut end_opt = s.find(';');
        while let Some(end) = end_opt {
            if end == 0 {
                break;
            }
            let prefix = &s[..end];
            let quotes = prefix.matches('"').count();
            let escaped_quotes = prefix.matches("\\\"").count();
            if (quotes.saturating_sub(escaped_quotes)) % 2 == 1 {
                end_opt = s[end + 1..].find(';').map(|rel| end + 1 + rel);
            } else {
                break;
            }
        }
        let end = end_opt.unwrap_or(s.len());
        let f = &s[..end];
        out.push(f.trim().to_string());
        s = &s[end..];
    }
    out
}

fn parse_header_rs(line: &str) -> (String, PyDict) {
    let full = format!(";{line}");
    let parts = parseparam_vec(&full);
    let mut iter = parts.into_iter();
    let key = iter.next().unwrap_or_default();
    let mut pdict = PyDict::default();
    for p in iter {
        if let Some(i) = p.find('=') {
            let name = p[..i].trim().to_lowercase();
            let raw_val = p[i + 1..].trim();
            let value = if raw_val.len() >= 2 && raw_val.starts_with('"') && raw_val.ends_with('"')
            {
                let inner = &raw_val[1..raw_val.len() - 1];
                inner.replace("\\\\", "\\").replace("\\\"", "\"")
            } else {
                raw_val.to_string()
            };
            pdict.insert(crate::value::PyKey::str_from(&name), Value::string(value));
        }
    }
    (key, pdict)
}

// ---------------------------------------------------------------------------
// Logging helpers
// ---------------------------------------------------------------------------

fn initlog_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "initlog() takes no keyword arguments",
        ));
    }
    let warnings_mod = dep(interp, "warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_warn = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("cgi.log() is deprecated as of 3.10. Use logging instead"),
            dep_warn,
        ],
        &[("stacklevel", Value::int(2))],
    )?;

    let logfile = cgi_attr(interp, "logfile")?;
    let mut logfp = cgi_attr(interp, "logfp")?;
    if truthy(interp, &logfile)? && !truthy(interp, &logfp)? {
        let opened = try_swallow(
            || {
                call_kw(
                    interp,
                    Value::builtin_function("open"),
                    &[logfile.clone(), Value::string("a")],
                    &[("encoding", Value::string("locale"))],
                )
            },
            |err| err.class_name_is("OSError"),
        )?;
        if let Ok(fp) = opened {
            set_cgi_attr(interp, "logfp", fp.clone())?;
            logfp = fp;
        }
    }
    let next_log = if !truthy(interp, &logfp)? {
        cgi_attr(interp, "nolog")?
    } else {
        cgi_attr(interp, "dolog")?
    };
    set_cgi_attr(interp, "log", next_log.clone())?;
    interp.call_function_expanded(next_log, args)
}

fn dolog_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "dolog() takes no keyword arguments",
        ));
    }
    let Some((fmt_arg, rest)) = args.split_first() else {
        return Err(PyError::named(
            "TypeError",
            "dolog() missing 1 required positional argument: 'fmt'",
        ));
    };
    let rest_tuple = Value::tuple(rest.iter().map(|a| a.value.clone()).collect());
    let formatted = interp.eval_binary(fmt_arg.value.clone(), BinaryOp::Mod, rest_tuple)?;
    let line = interp.eval_binary(formatted, BinaryOp::Add, Value::string("\n"))?;
    let logfp = cgi_attr(interp, "logfp")?;
    call_method(interp, &logfp, "write", &[line])?;
    Ok(Value::none())
}

fn nolog_impl(args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "nolog() takes no keyword arguments",
        ));
    }
    Ok(Value::none())
}

fn closelog_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_CLOSELOG, args)?;
    set_cgi_attr(interp, "logfile", Value::string(""))?;
    let logfp = cgi_attr(interp, "logfp")?;
    if truthy(interp, &logfp)? {
        call_method(interp, &logfp, "close", &[])?;
        set_cgi_attr(interp, "logfp", Value::none())?;
    }
    let initlog_fn = cgi_attr(interp, "initlog")?;
    set_cgi_attr(interp, "log", initlog_fn)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// parse & parse_multipart
// ---------------------------------------------------------------------------

fn parse_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PARSE, args)?;
    let mut fp = b.take_or_none(0);
    let environ = match b.take(1) {
        Some(v) => v,
        None => default_environ(interp)?,
    };
    let keep_blank_values = b.take(2).unwrap_or_else(|| Value::int(0));
    let strict_parsing = b.take(3).unwrap_or_else(|| Value::int(0));
    let separator = b.take(4).unwrap_or_else(|| Value::string("&"));

    let sys_mod = dep(interp, "sys")?;
    if fp.is_none() {
        fp = interp.get_attr(&sys_mod, "stdin")?;
    }

    let encoding = if hasattr(interp, &fp, "encoding")? {
        interp.get_attr(&fp, "encoding")?
    } else {
        Value::string("latin-1")
    };

    let tiw = cgi_attr(interp, "TextIOWrapper")?;
    if isinstance(interp, &fp, tiw)? {
        fp = interp.get_attr(&fp, "buffer")?;
    }

    let req_method_key = Value::string("REQUEST_METHOD");
    if !contains(interp, &environ, &req_method_key)? {
        setitem(
            interp,
            &environ,
            req_method_key.clone(),
            Value::string("GET"),
        )?;
    }
    let method_val = getitem(interp, &environ, req_method_key)?;
    let method_is_post = values_equal(interp, &method_val, &Value::string("POST"))?;

    let qs_key = Value::string("QUERY_STRING");
    let argv = interp.get_attr(&sys_mod, "argv")?;
    let argv_items = interp.collect_iterable(&argv)?;

    let qs: Value = if method_is_post {
        let ct_val = getitem(interp, &environ, Value::string("CONTENT_TYPE"))?;
        let ct_str = py_str(interp, &ct_val)?;
        let (ctype, pdict) = parse_header_rs(&ct_str);
        if ctype == "multipart/form-data" {
            let pm = cgi_attr(interp, "parse_multipart")?;
            return call_kw(
                interp,
                pm,
                &[fp, Value::dict(pdict)],
                &[("separator", separator)],
            );
        }
        let mut qs_str = if ctype == "application/x-www-form-urlencoded" {
            let cl_val = getitem(interp, &environ, Value::string("CONTENT_LENGTH"))?;
            let clength = py_int(interp, &cl_val)?;
            check_maxlen(interp, clength)?;
            let raw = call_method(interp, &fp, "read", &[Value::int(clength)])?;
            let decoded = call_method(interp, &raw, "decode", std::slice::from_ref(&encoding))?;
            py_str(interp, &decoded)?
        } else {
            String::new()
        };
        if contains(interp, &environ, &qs_key)? {
            if !qs_str.is_empty() {
                qs_str.push('&');
            }
            let env_qs = getitem(interp, &environ, qs_key.clone())?;
            qs_str.push_str(&py_str(interp, &env_qs)?);
        } else if argv_items.len() > 1 {
            if !qs_str.is_empty() {
                qs_str.push('&');
            }
            qs_str.push_str(&py_str(interp, &argv_items[1])?);
        }
        let qs_val = Value::string(qs_str);
        setitem(interp, &environ, qs_key, qs_val.clone())?;
        qs_val
    } else if contains(interp, &environ, &qs_key)? {
        getitem(interp, &environ, qs_key)?
    } else {
        let qs_val = if argv_items.len() > 1 {
            argv_items[1].clone()
        } else {
            Value::string("")
        };
        setitem(interp, &environ, qs_key, qs_val.clone())?;
        qs_val
    };

    let urllib_parse = interp.load_module("urllib.parse")?;
    let parse_qs = interp.get_attr(&urllib_parse, "parse_qs")?;
    call_kw(
        interp,
        parse_qs,
        &[qs, keep_blank_values, strict_parsing],
        &[("encoding", encoding), ("separator", separator)],
    )
}

fn parse_multipart_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PARSE_MULTIPART, args)?;
    let fp = b.take_or_none(0);
    let pdict = b.take_or_none(1);
    let encoding = b.take(2).unwrap_or_else(|| Value::string("utf-8"));
    let errors = b.take(3).unwrap_or_else(|| Value::string("replace"));
    let separator = b.take(4).unwrap_or_else(|| Value::string("&"));

    let raw_boundary = getitem(interp, &pdict, Value::string("boundary"))?;
    let boundary_val = call_method(interp, &raw_boundary, "decode", &[Value::string("ascii")])?;
    let boundary = py_str(interp, &boundary_val)?;
    let ctype = format!("multipart/form-data; boundary={boundary}");

    let msg_cls = cgi_attr(interp, "Message")?;
    let headers = call_pos(interp, msg_cls, &[])?;
    call_method(interp, &headers, "set_type", &[Value::string(ctype)])?;

    let cl_key = Value::string("CONTENT-LENGTH");
    let cl_res = try_swallow(
        || getitem(interp, &pdict, cl_key),
        |err| err.class_name_is("KeyError"),
    )?;
    if let Ok(cl_val) = cl_res {
        setitem(interp, &headers, Value::string("Content-Length"), cl_val)?;
    }

    let mut env = PyDict::default();
    env.insert(
        crate::value::PyKey::str_from("REQUEST_METHOD"),
        Value::string("POST"),
    );
    let fs_cls = cgi_attr(interp, "FieldStorage")?;
    let fs = call_kw(
        interp,
        fs_cls,
        &[fp],
        &[
            ("headers", headers),
            ("encoding", encoding),
            ("errors", errors),
            ("environ", Value::dict(env)),
            ("separator", separator),
        ],
    )?;

    let keys = interp.collect_iterable(&fs)?;
    let out = Value::dict(PyDict::default());
    for k in keys {
        let vals = call_method(interp, &fs, "getlist", std::slice::from_ref(&k))?;
        setitem(interp, &out, k, vals)?;
    }
    Ok(out)
}

fn valid_boundary_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_VALID_BOUNDARY, args)?;
    let s = b.take_or_none(0);
    let re_mod = interp.load_module("re")?;
    let pattern = if matches!(s.kind(), ValueKind::Bytes(_)) {
        Value::bytes(b"^[ -~]{0,200}[!-~]$".to_vec())
    } else {
        Value::string("^[ -~]{0,200}[!-~]$")
    };
    call_method(interp, &re_mod, "match", &[pattern, s])
}

// ---------------------------------------------------------------------------
// MiniFieldStorage
// ---------------------------------------------------------------------------

fn mini_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_MINI_INIT, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or_none(1);
    let value = b.take_or_none(2);
    interp.assign_attr(this.clone(), "name", name)?;
    interp.assign_attr(this, "value", value)?;
    Ok(Value::none())
}

fn mini_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_MINI_REPR, args)?;
    let this = b.take_or_none(0);
    let name = interp.get_attr(&this, "name")?;
    let value = interp.get_attr(&this, "value")?;
    interp.eval_binary(
        Value::string("MiniFieldStorage(%r, %r)"),
        BinaryOp::Mod,
        Value::tuple(vec![name, value]),
    )
}

// ---------------------------------------------------------------------------
// FieldStorage
// ---------------------------------------------------------------------------

fn fs_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_INIT, args)?;
    let this = b.take_or_none(0);
    let mut fp = b.take_or_none(1);
    let mut headers = b.take_or_none(2);
    let outerboundary = b.take(3).unwrap_or_else(|| Value::bytes(Vec::new()));
    let environ = match b.take(4) {
        Some(v) => v,
        None => default_environ(interp)?,
    };
    let keep_blank_values = b.take(5).unwrap_or_else(|| Value::int(0));
    let strict_parsing = b.take(6).unwrap_or_else(|| Value::int(0));
    let limit = b.take_or_none(7);
    let encoding = b.take(8).unwrap_or_else(|| Value::string("utf-8"));
    let errors = b.take(9).unwrap_or_else(|| Value::string("replace"));
    let max_num_fields = b.take_or_none(10);
    let separator = b.take(11).unwrap_or_else(|| Value::string("&"));

    let mut method = "GET".to_string();
    interp.assign_attr(this.clone(), "keep_blank_values", keep_blank_values.clone())?;
    interp.assign_attr(this.clone(), "strict_parsing", strict_parsing.clone())?;
    interp.assign_attr(this.clone(), "max_num_fields", max_num_fields)?;
    interp.assign_attr(this.clone(), "separator", separator)?;

    let req_method_key = Value::string("REQUEST_METHOD");
    if contains(interp, &environ, &req_method_key)? {
        let m_val = getitem(interp, &environ, req_method_key)?;
        method = py_str(interp, &m_val)?.to_uppercase();
    }
    interp.assign_attr(this.clone(), "qs_on_post", Value::none())?;

    let sys_mod = dep(interp, "sys")?;
    let qs_key = Value::string("QUERY_STRING");
    if method == "GET" || method == "HEAD" {
        let qs_val = if contains(interp, &environ, &qs_key)? {
            getitem(interp, &environ, qs_key.clone())?
        } else {
            let argv = interp.get_attr(&sys_mod, "argv")?;
            let argv_items = interp.collect_iterable(&argv)?;
            if argv_items.len() > 1 {
                argv_items[1].clone()
            } else {
                Value::string("")
            }
        };
        let locale_mod = dep(interp, "locale")?;
        let pref_enc = call_method(interp, &locale_mod, "getpreferredencoding", &[])?;
        let qs_bytes = call_method(
            interp,
            &qs_val,
            "encode",
            &[pref_enc, Value::string("surrogateescape")],
        )?;
        let bytes_io_cls = cgi_attr(interp, "BytesIO")?;
        fp = call_pos(interp, bytes_io_cls, &[qs_bytes])?;
        if headers.is_none() {
            let mut h = PyDict::default();
            h.insert(
                crate::value::PyKey::str_from("content-type"),
                Value::string("application/x-www-form-urlencoded"),
            );
            headers = Value::dict(h);
        }
    }

    if headers.is_none() {
        let mut h = PyDict::default();
        if method == "POST" {
            h.insert(
                crate::value::PyKey::str_from("content-type"),
                Value::string("application/x-www-form-urlencoded"),
            );
        }
        let ct_key = Value::string("CONTENT_TYPE");
        if contains(interp, &environ, &ct_key)? {
            let v = getitem(interp, &environ, ct_key)?;
            h.insert(crate::value::PyKey::str_from("content-type"), v);
        }
        if contains(interp, &environ, &qs_key)? {
            let v = getitem(interp, &environ, qs_key)?;
            interp.assign_attr(this.clone(), "qs_on_post", v)?;
        }
        let cl_key = Value::string("CONTENT_LENGTH");
        if contains(interp, &environ, &cl_key)? {
            let v = getitem(interp, &environ, cl_key)?;
            h.insert(crate::value::PyKey::str_from("content-length"), v);
        }
        headers = Value::dict(h);
    } else {
        let mapping_cls = cgi_attr(interp, "Mapping")?;
        let message_cls = cgi_attr(interp, "Message")?;
        let ok = isinstance(
            interp,
            &headers,
            Value::tuple(vec![mapping_cls, message_cls]),
        )?;
        if !ok {
            return Err(PyError::named(
                "TypeError",
                "headers must be mapping or an instance of email.message.Message",
            ));
        }
    }
    interp.assign_attr(this.clone(), "headers", headers.clone())?;

    let tiw = cgi_attr(interp, "TextIOWrapper")?;
    let actual_fp = if fp.is_none() {
        let stdin = interp.get_attr(&sys_mod, "stdin")?;
        interp.get_attr(&stdin, "buffer")?
    } else if isinstance(interp, &fp, tiw)? {
        interp.get_attr(&fp, "buffer")?
    } else {
        if !(hasattr(interp, &fp, "read")? && hasattr(interp, &fp, "readline")?) {
            return Err(PyError::named("TypeError", "fp must be file pointer"));
        }
        fp
    };
    interp.assign_attr(this.clone(), "fp", actual_fp)?;
    interp.assign_attr(this.clone(), "encoding", encoding.clone())?;
    interp.assign_attr(this.clone(), "errors", errors.clone())?;

    if !matches!(outerboundary.kind(), ValueKind::Bytes(_)) {
        return Err(PyError::named(
            "TypeError",
            format!(
                "outerboundary must be bytes, not {}",
                value_type_name_str(&outerboundary)
            ),
        ));
    }
    interp.assign_attr(this.clone(), "outerboundary", outerboundary.clone())?;
    interp.assign_attr(this.clone(), "bytes_read", Value::int(0))?;
    interp.assign_attr(this.clone(), "limit", limit.clone())?;

    // Process content-disposition header
    let cdisp_key = Value::string("content-disposition");
    let (cdisp, cdisp_pdict) = if contains(interp, &headers, &cdisp_key)? {
        let raw = getitem(interp, &headers, cdisp_key)?;
        parse_header_rs(&py_str(interp, &raw)?)
    } else {
        (String::new(), PyDict::default())
    };
    let name_val = cdisp_pdict
        .get(&crate::value::PyKey::str_from("name"))
        .cloned()
        .unwrap_or_else(Value::none);
    let filename_val = cdisp_pdict
        .get(&crate::value::PyKey::str_from("filename"))
        .cloned()
        .unwrap_or_else(Value::none);
    let is_binary = !filename_val.is_none();

    interp.assign_attr(this.clone(), "disposition", Value::string(cdisp))?;
    interp.assign_attr(
        this.clone(),
        "disposition_options",
        Value::dict(cdisp_pdict),
    )?;
    interp.assign_attr(this.clone(), "name", name_val)?;
    interp.assign_attr(this.clone(), "filename", filename_val)?;
    interp.assign_attr(this.clone(), "_binary_file", Value::bool_(is_binary))?;

    // Process content-type header
    let ct_key = Value::string("content-type");
    let has_outer = truthy(interp, &outerboundary)?;
    let (ctype, ct_pdict) = if contains(interp, &headers, &ct_key)? {
        let raw = getitem(interp, &headers, ct_key)?;
        parse_header_rs(&py_str(interp, &raw)?)
    } else if has_outer || method != "POST" {
        ("text/plain".to_string(), PyDict::default())
    } else {
        (
            "application/x-www-form-urlencoded".to_string(),
            PyDict::default(),
        )
    };
    let innerboundary =
        if let Some(b_val) = ct_pdict.get(&crate::value::PyKey::str_from("boundary")) {
            call_method(interp, b_val, "encode", &[encoding, errors])?
        } else {
            Value::bytes(Vec::new())
        };

    interp.assign_attr(this.clone(), "type", Value::string(ctype.clone()))?;
    interp.assign_attr(this.clone(), "type_options", Value::dict(ct_pdict))?;
    interp.assign_attr(this.clone(), "innerboundary", innerboundary)?;

    let mut clen: i64 = -1;
    let cl_key = Value::string("content-length");
    if contains(interp, &headers, &cl_key)? {
        let raw_cl = getitem(interp, &headers, cl_key)?;
        let parsed = try_swallow(
            || py_int(interp, &raw_cl),
            |err| err.class_name_is("ValueError"),
        )?;
        if let Ok(n) = parsed {
            clen = n;
        }
        check_maxlen(interp, clen)?;
    }
    interp.assign_attr(this.clone(), "length", Value::int(clen))?;
    if limit.is_none() && clen >= 0 {
        interp.assign_attr(this.clone(), "limit", Value::int(clen))?;
    }

    interp.assign_attr(this.clone(), "list", Value::none())?;
    interp.assign_attr(this.clone(), "file", Value::none())?;
    interp.assign_attr(this.clone(), "done", Value::int(0))?;

    if ctype == "application/x-www-form-urlencoded" {
        call_method(interp, &this, "read_urlencoded", &[])?;
    } else if ctype.starts_with("multipart/") {
        call_method(
            interp,
            &this,
            "read_multi",
            &[environ, keep_blank_values, strict_parsing],
        )?;
    } else {
        call_method(interp, &this, "read_single", &[])?;
    }
    Ok(Value::none())
}

fn fs_del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let _ = try_swallow(
        || {
            let file = interp.get_attr(&this, "file")?;
            call_method(interp, &file, "close", &[])
        },
        |err| err.class_name_is("AttributeError"),
    )?;
    Ok(Value::none())
}

fn fs_enter(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    Ok(b.take_or_none(0))
}

fn fs_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((first, _)) = args.split_first() else {
        return Err(PyError::named(
            "TypeError",
            "FieldStorage.__exit__() missing 1 required positional argument: 'self'",
        ));
    };
    let file = interp.get_attr(&first.value, "file")?;
    call_method(interp, &file, "close", &[])?;
    Ok(Value::none())
}

fn fs_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let name = interp.get_attr(&this, "name")?;
    let filename = interp.get_attr(&this, "filename")?;
    let value = interp.get_attr(&this, "value")?;
    interp.eval_binary(
        Value::string("FieldStorage(%r, %r, %r)"),
        BinaryOp::Mod,
        Value::tuple(vec![name, filename, value]),
    )
}

fn fs_iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let keys = call_method(interp, &this, "keys", &[])?;
    builtin(interp, "iter", &[keys])
}

fn fs_getattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_GETATTR, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or_none(1);
    let name_str = py_str(interp, &name)?;
    if name_str != "value" {
        return Err(PyError::named("AttributeError", name_str));
    }
    let file = interp.get_attr(&this, "file")?;
    if truthy(interp, &file)? {
        call_method(interp, &file, "seek", &[Value::int(0)])?;
        let val = call_method(interp, &file, "read", &[])?;
        call_method(interp, &file, "seek", &[Value::int(0)])?;
        return Ok(val);
    }
    let list = interp.get_attr(&this, "list")?;
    if !list.is_none() {
        return Ok(list);
    }
    Ok(Value::none())
}

fn fs_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_GETITEM, args)?;
    let this = b.take_or_none(0);
    let key = b.take_or_none(1);
    let list = interp.get_attr(&this, "list")?;
    if list.is_none() {
        return Err(PyError::named("TypeError", "not indexable"));
    }
    let items = interp.collect_iterable(&list)?;
    let mut found = Vec::new();
    for item in items {
        let item_name = interp.get_attr(&item, "name")?;
        if values_equal(interp, &item_name, &key)? {
            found.push(item);
        }
    }
    if found.is_empty() {
        let key_repr = builtin(interp, "repr", std::slice::from_ref(&key))?;
        return Err(PyError::named("KeyError", py_str(interp, &key_repr)?));
    }
    if found.len() == 1 {
        Ok(found.into_iter().next().unwrap())
    } else {
        Ok(Value::list(found))
    }
}

fn fs_getvalue(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_GETVALUE, args)?;
    let this = b.take_or_none(0);
    let key = b.take_or_none(1);
    let default = b.take_or_none(2);
    if contains(interp, &this, &key)? {
        let val = getitem(interp, &this, key)?;
        if matches!(val.kind(), ValueKind::List(_)) {
            let items = interp.collect_iterable(&val)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(interp.get_attr(&item, "value")?);
            }
            Ok(Value::list(out))
        } else {
            interp.get_attr(&val, "value")
        }
    } else {
        Ok(default)
    }
}

fn fs_getfirst(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_GETFIRST, args)?;
    let this = b.take_or_none(0);
    let key = b.take_or_none(1);
    let default = b.take_or_none(2);
    if contains(interp, &this, &key)? {
        let val = getitem(interp, &this, key)?;
        if matches!(val.kind(), ValueKind::List(_)) {
            let items = interp.collect_iterable(&val)?;
            interp.get_attr(&items[0], "value")
        } else {
            interp.get_attr(&val, "value")
        }
    } else {
        Ok(default)
    }
}

fn fs_getlist(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_GETLIST, args)?;
    let this = b.take_or_none(0);
    let key = b.take_or_none(1);
    if contains(interp, &this, &key)? {
        let val = getitem(interp, &this, key)?;
        if matches!(val.kind(), ValueKind::List(_)) {
            let items = interp.collect_iterable(&val)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(interp.get_attr(&item, "value")?);
            }
            Ok(Value::list(out))
        } else {
            Ok(Value::list(vec![interp.get_attr(&val, "value")?]))
        }
    } else {
        Ok(Value::list(Vec::new()))
    }
}

fn fs_keys(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let list = interp.get_attr(&this, "list")?;
    if list.is_none() {
        return Err(PyError::named("TypeError", "not indexable"));
    }
    let items = interp.collect_iterable(&list)?;
    let mut unique: Vec<Value> = Vec::new();
    for item in items {
        let name = interp.get_attr(&item, "name")?;
        let mut seen = false;
        for existing in &unique {
            if values_equal(interp, existing, &name)? {
                seen = true;
                break;
            }
        }
        if !seen {
            unique.push(name);
        }
    }
    Ok(Value::list(unique))
}

fn fs_contains(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_CONTAINS, args)?;
    let this = b.take_or_none(0);
    let key = b.take_or_none(1);
    let list = interp.get_attr(&this, "list")?;
    if list.is_none() {
        return Err(PyError::named("TypeError", "not indexable"));
    }
    let items = interp.collect_iterable(&list)?;
    for item in items {
        let name = interp.get_attr(&item, "name")?;
        if values_equal(interp, &name, &key)? {
            return Ok(Value::bool_(true));
        }
    }
    Ok(Value::bool_(false))
}

fn fs_len(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let keys = call_method(interp, &this, "keys", &[])?;
    builtin(interp, "len", &[keys])
}

fn fs_bool(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let list = interp.get_attr(&this, "list")?;
    if list.is_none() {
        return Err(PyError::named("TypeError", "Cannot be converted to bool."));
    }
    Ok(Value::bool_(truthy(interp, &list)?))
}

fn fs_read_urlencoded(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let fp = interp.get_attr(&this, "fp")?;
    let length = interp.get_attr(&this, "length")?;
    let raw_qs = call_method(interp, &fp, "read", &[length])?;
    if !matches!(raw_qs.kind(), ValueKind::Bytes(_)) {
        let fp_str = py_str(interp, &fp)?;
        return Err(PyError::named(
            "ValueError",
            format!(
                "{fp_str} should return bytes, got {}",
                value_type_name_str(&raw_qs)
            ),
        ));
    }
    let encoding = interp.get_attr(&this, "encoding")?;
    let errors = interp.get_attr(&this, "errors")?;
    let decoded = call_method(
        interp,
        &raw_qs,
        "decode",
        &[encoding.clone(), errors.clone()],
    )?;
    let mut qs = py_str(interp, &decoded)?;
    let qs_on_post = interp.get_attr(&this, "qs_on_post")?;
    if truthy(interp, &qs_on_post)? {
        qs.push('&');
        qs.push_str(&py_str(interp, &qs_on_post)?);
    }

    let keep_blank_values = interp.get_attr(&this, "keep_blank_values")?;
    let strict_parsing = interp.get_attr(&this, "strict_parsing")?;
    let max_num_fields = interp.get_attr(&this, "max_num_fields")?;
    let separator = interp.get_attr(&this, "separator")?;

    let urllib_parse = interp.load_module("urllib.parse")?;
    let parse_qsl = interp.get_attr(&urllib_parse, "parse_qsl")?;
    let query = call_kw(
        interp,
        parse_qsl,
        &[Value::string(qs), keep_blank_values, strict_parsing],
        &[
            ("encoding", encoding),
            ("errors", errors),
            ("max_num_fields", max_num_fields),
            ("separator", separator),
        ],
    )?;

    let mini_cls = cgi_attr(interp, "MiniFieldStorage")?;
    let pairs = interp.collect_iterable(&query)?;
    let mut list_items = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let elems = interp.collect_iterable(&pair)?;
        if elems.len() == 2 {
            list_items.push(call_pos(
                interp,
                mini_cls.clone(),
                &[elems[0].clone(), elems[1].clone()],
            )?);
        }
    }
    interp.assign_attr(this.clone(), "list", Value::list(list_items))?;
    call_method(interp, &this, "skip_lines", &[])?;
    Ok(Value::none())
}

fn fs_read_multi(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_READ_MULTI, args)?;
    let this = b.take_or_none(0);
    let environ = b.take_or_none(1);
    let keep_blank_values = b.take_or_none(2);
    let strict_parsing = b.take_or_none(3);

    let ib = interp.get_attr(&this, "innerboundary")?;
    let vb_fn = cgi_attr(interp, "valid_boundary")?;
    let vb_res = call_pos(interp, vb_fn, std::slice::from_ref(&ib))?;
    if !truthy(interp, &vb_res)? {
        let ib_repr = builtin(interp, "repr", std::slice::from_ref(&ib))?;
        return Err(PyError::named(
            "ValueError",
            format!(
                "Invalid boundary in multipart form: {}",
                py_str(interp, &ib_repr)?
            ),
        ));
    }

    let list_val = Value::list(Vec::new());
    interp.assign_attr(this.clone(), "list", list_val.clone())?;

    let encoding = interp.get_attr(&this, "encoding")?;
    let errors = interp.get_attr(&this, "errors")?;
    let separator = interp.get_attr(&this, "separator")?;
    let mut max_num_fields = interp.get_attr(&this, "max_num_fields")?;

    let qs_on_post = interp.get_attr(&this, "qs_on_post")?;
    if truthy(interp, &qs_on_post)? {
        let urllib_parse = interp.load_module("urllib.parse")?;
        let parse_qsl = interp.get_attr(&urllib_parse, "parse_qsl")?;
        let self_kbv = interp.get_attr(&this, "keep_blank_values")?;
        let self_sp = interp.get_attr(&this, "strict_parsing")?;
        let query = call_kw(
            interp,
            parse_qsl,
            &[qs_on_post, self_kbv, self_sp],
            &[
                ("encoding", encoding.clone()),
                ("errors", errors.clone()),
                ("max_num_fields", max_num_fields.clone()),
                ("separator", separator.clone()),
            ],
        )?;
        let mini_cls = cgi_attr(interp, "MiniFieldStorage")?;
        for pair in interp.collect_iterable(&query)? {
            let elems = interp.collect_iterable(&pair)?;
            if elems.len() == 2 {
                let item = call_pos(
                    interp,
                    mini_cls.clone(),
                    &[elems[0].clone(), elems[1].clone()],
                )?;
                list_val.list_push(item)?;
            }
        }
    }

    let fsc = interp.get_attr(&this, "FieldStorageClass")?;
    let klass = if truthy(interp, &fsc)? {
        fsc
    } else {
        interp.get_attr(&this, "__class__")?
    };

    let fp = interp.get_attr(&this, "fp")?;
    let mut first_line_val = call_method(interp, &fp, "readline", &[])?;
    let mut first_line = expect_bytes(&first_line_val, &fp, interp)?;
    let br_val = interp.get_attr(&this, "bytes_read")?;
    let mut bytes_read = py_int(interp, &br_val)? + first_line.len() as i64;
    interp.assign_attr(this.clone(), "bytes_read", Value::int(bytes_read))?;

    let ib_bytes = match ib.kind() {
        ValueKind::Bytes(b) => b.as_ref().to_vec(),
        _ => Vec::new(),
    };
    let mut target_boundary = Vec::with_capacity(2 + ib_bytes.len());
    target_boundary.extend_from_slice(b"--");
    target_boundary.extend_from_slice(&ib_bytes);

    while trim_ascii_whitespace(&first_line) != target_boundary.as_slice() && !first_line.is_empty()
    {
        first_line_val = call_method(interp, &fp, "readline", &[])?;
        first_line = expect_bytes(&first_line_val, &fp, interp)?;
        bytes_read += first_line.len() as i64;
        interp.assign_attr(this.clone(), "bytes_read", Value::int(bytes_read))?;
    }

    let mut max_fields_i: Option<i64> = if max_num_fields.is_none() {
        None
    } else {
        let initial = py_int(interp, &max_num_fields)?;
        let cur_len = interp.collect_iterable(&list_val)?.len() as i64;
        let rem = initial - cur_len;
        max_num_fields = Value::int(rem);
        Some(rem)
    };

    let feed_parser_cls = cgi_attr(interp, "FeedParser")?;
    let self_limit = interp.get_attr(&this, "limit")?;
    let len_val = interp.get_attr(&this, "length")?;
    let self_length = py_int(interp, &len_val)?;

    loop {
        let parser = call_pos(interp, feed_parser_cls.clone(), &[])?;
        let mut hdr_text: Vec<u8> = Vec::new();
        loop {
            let data_val = call_method(interp, &fp, "readline", &[])?;
            let data = expect_bytes(&data_val, &fp, interp)?;
            hdr_text.extend_from_slice(&data);
            if trim_ascii_whitespace(&data).is_empty() {
                break;
            }
        }
        if hdr_text.is_empty() {
            break;
        }
        bytes_read += hdr_text.len() as i64;
        interp.assign_attr(this.clone(), "bytes_read", Value::int(bytes_read))?;

        let decoded_hdr = call_method(
            interp,
            &Value::bytes(hdr_text),
            "decode",
            &[encoding.clone(), errors.clone()],
        )?;
        call_method(interp, &parser, "feed", &[decoded_hdr])?;
        let headers = call_method(interp, &parser, "close", &[])?;

        let cl_key = Value::string("content-length");
        if contains(interp, &headers, &cl_key)? {
            delitem(interp, &headers, cl_key)?;
        }

        let part_limit = if self_limit.is_none() {
            Value::none()
        } else {
            let lim = py_int(interp, &self_limit)?;
            Value::int(lim - bytes_read)
        };

        let part = call_pos(
            interp,
            klass.clone(),
            &[
                fp.clone(),
                headers,
                ib.clone(),
                environ.clone(),
                keep_blank_values.clone(),
                strict_parsing.clone(),
                part_limit,
                encoding.clone(),
                errors.clone(),
                max_num_fields.clone(),
                separator.clone(),
            ],
        )?;

        if let Some(ref mut rem) = max_fields_i {
            *rem -= 1;
            let part_list = interp.get_attr(&part, "list")?;
            if truthy(interp, &part_list)? {
                let plen = interp.collect_iterable(&part_list)?.len() as i64;
                *rem -= plen;
            }
            if *rem < 0 {
                return Err(PyError::named(
                    "ValueError",
                    "Max number of fields exceeded",
                ));
            }
            max_num_fields = Value::int(*rem);
        }

        let part_br_val = interp.get_attr(&part, "bytes_read")?;
        let part_br = py_int(interp, &part_br_val)?;
        bytes_read += part_br;
        interp.assign_attr(this.clone(), "bytes_read", Value::int(bytes_read))?;
        list_val.list_push(part.clone())?;

        let part_done = interp.get_attr(&part, "done")?;
        if truthy(interp, &part_done)? || (self_length > 0 && bytes_read >= self_length) {
            break;
        }
    }

    call_method(interp, &this, "skip_lines", &[])?;
    Ok(Value::none())
}

fn fs_read_single(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let len_val = interp.get_attr(&this, "length")?;
    let length = py_int(interp, &len_val)?;
    if length >= 0 {
        call_method(interp, &this, "read_binary", &[])?;
        call_method(interp, &this, "skip_lines", &[])?;
    } else {
        call_method(interp, &this, "read_lines", &[])?;
    }
    let file = interp.get_attr(&this, "file")?;
    call_method(interp, &file, "seek", &[Value::int(0)])?;
    Ok(Value::none())
}

fn fs_read_binary(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let file = call_method(interp, &this, "make_file", &[])?;
    interp.assign_attr(this.clone(), "file", file.clone())?;
    let len_val = interp.get_attr(&this, "length")?;
    let mut todo = py_int(interp, &len_val)?;
    let buf_val = interp.get_attr(&this, "bufsize")?;
    let bufsize = py_int(interp, &buf_val)?;
    let fp = interp.get_attr(&this, "fp")?;
    let br_val = interp.get_attr(&this, "bytes_read")?;
    let mut bytes_read = py_int(interp, &br_val)?;

    if todo >= 0 {
        while todo > 0 {
            let chunk = todo.min(bufsize);
            let data_val = call_method(interp, &fp, "read", &[Value::int(chunk)])?;
            let data = expect_bytes(&data_val, &fp, interp)?;
            bytes_read += data.len() as i64;
            interp.assign_attr(this.clone(), "bytes_read", Value::int(bytes_read))?;
            if data.is_empty() {
                interp.assign_attr(this.clone(), "done", Value::int(-1))?;
                break;
            }
            call_method(interp, &file, "write", &[data_val])?;
            todo -= data.len() as i64;
        }
    }
    Ok(Value::none())
}

fn fs_read_lines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let bin_val = interp.get_attr(&this, "_binary_file")?;
    let is_binary = truthy(interp, &bin_val)?;
    let buf = if is_binary {
        let cls = cgi_attr(interp, "BytesIO")?;
        call_pos(interp, cls, &[])?
    } else {
        let cls = cgi_attr(interp, "StringIO")?;
        call_pos(interp, cls, &[])?
    };
    interp.assign_attr(this.clone(), "file", buf.clone())?;
    interp.assign_attr(this.clone(), "_FieldStorage__file", buf)?;

    let outer = interp.get_attr(&this, "outerboundary")?;
    if truthy(interp, &outer)? {
        call_method(interp, &this, "read_lines_to_outerboundary", &[])?;
    } else {
        call_method(interp, &this, "read_lines_to_eof", &[])?;
    }
    Ok(Value::none())
}

fn fs_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_WRITE, args)?;
    let this = b.take_or_none(0);
    let line = b.take_or_none(1);

    let len_val = builtin(interp, "len", std::slice::from_ref(&line))?;
    let line_len = py_int(interp, &len_val)?;
    let priv_file = interp.get_attr(&this, "_FieldStorage__file")?;
    if !priv_file.is_none() {
        let tell_val = call_method(interp, &priv_file, "tell", &[])?;
        let pos = py_int(interp, &tell_val)?;
        if pos + line_len > 1000 {
            let new_file = call_method(interp, &this, "make_file", &[])?;
            interp.assign_attr(this.clone(), "file", new_file.clone())?;
            let data = call_method(interp, &priv_file, "getvalue", &[])?;
            call_method(interp, &new_file, "write", &[data])?;
            interp.assign_attr(this.clone(), "_FieldStorage__file", Value::none())?;
        }
    }
    let file = interp.get_attr(&this, "file")?;
    let bin_val = interp.get_attr(&this, "_binary_file")?;
    let is_binary = truthy(interp, &bin_val)?;
    if is_binary {
        call_method(interp, &file, "write", &[line])?;
    } else {
        let encoding = interp.get_attr(&this, "encoding")?;
        let errors = interp.get_attr(&this, "errors")?;
        let text = call_method(interp, &line, "decode", &[encoding, errors])?;
        call_method(interp, &file, "write", &[text])?;
    }
    Ok(Value::none())
}

fn fs_read_lines_to_eof(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let fp = interp.get_attr(&this, "fp")?;
    let br_val = interp.get_attr(&this, "bytes_read")?;
    let mut bytes_read = py_int(interp, &br_val)?;
    loop {
        let line_val = call_method(interp, &fp, "readline", &[Value::int(1 << 16)])?;
        let len_v = builtin(interp, "len", std::slice::from_ref(&line_val))?;
        let line_len = py_int(interp, &len_v)?;
        bytes_read += line_len;
        interp.assign_attr(this.clone(), "bytes_read", Value::int(bytes_read))?;
        if !truthy(interp, &line_val)? {
            interp.assign_attr(this.clone(), "done", Value::int(-1))?;
            break;
        }
        call_method(interp, &this, "_FieldStorage__write", &[line_val])?;
    }
    Ok(Value::none())
}

fn fs_read_lines_to_outerboundary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let fp = interp.get_attr(&this, "fp")?;
    let outer = interp.get_attr(&this, "outerboundary")?;
    let outer_bytes = match outer.kind() {
        ValueKind::Bytes(b) => b.as_ref().to_vec(),
        _ => Vec::new(),
    };
    let mut next_boundary = Vec::with_capacity(2 + outer_bytes.len());
    next_boundary.extend_from_slice(b"--");
    next_boundary.extend_from_slice(&outer_bytes);
    let mut last_boundary = next_boundary.clone();
    last_boundary.extend_from_slice(b"--");

    let limit_val = interp.get_attr(&this, "limit")?;
    let limit_opt = if limit_val.is_none() {
        None
    } else {
        Some(py_int(interp, &limit_val)?)
    };
    let br_val = interp.get_attr(&this, "bytes_read")?;
    let mut bytes_read = py_int(interp, &br_val)?;

    let mut delim: Vec<u8> = Vec::new();
    let mut last_line_lfend = true;
    let mut read_count: i64 = 0;

    loop {
        if let Some(lim) = limit_opt
            && lim >= 0
            && lim <= read_count
        {
            break;
        }
        let line_val = call_method(interp, &fp, "readline", &[Value::int(1 << 16)])?;
        let mut line = expect_bytes(&line_val, &fp, interp)?;
        bytes_read += line.len() as i64;
        read_count += line.len() as i64;
        interp.assign_attr(this.clone(), "bytes_read", Value::int(bytes_read))?;
        if line.is_empty() {
            interp.assign_attr(this.clone(), "done", Value::int(-1))?;
            break;
        }
        if delim == b"\r" {
            let mut combined = Vec::with_capacity(1 + line.len());
            combined.push(b'\r');
            combined.extend_from_slice(&line);
            line = combined;
            delim.clear();
        }
        if line.starts_with(b"--") && last_line_lfend {
            let stripped = trim_ascii_whitespace_end(&line);
            if stripped == next_boundary.as_slice() {
                break;
            }
            if stripped == last_boundary.as_slice() {
                interp.assign_attr(this.clone(), "done", Value::int(1))?;
                break;
            }
        }
        let odelim = std::mem::take(&mut delim);
        if line.ends_with(b"\r\n") {
            delim.extend_from_slice(b"\r\n");
            line.truncate(line.len() - 2);
            last_line_lfend = true;
        } else if line.ends_with(b"\n") {
            delim.push(b'\n');
            line.truncate(line.len() - 1);
            last_line_lfend = true;
        } else if line.ends_with(b"\r") {
            delim.push(b'\r');
            line.truncate(line.len() - 1);
            last_line_lfend = false;
        } else {
            last_line_lfend = false;
        }
        let mut chunk = Vec::with_capacity(odelim.len() + line.len());
        chunk.extend_from_slice(&odelim);
        chunk.extend_from_slice(&line);
        call_method(
            interp,
            &this,
            "_FieldStorage__write",
            &[Value::bytes(chunk)],
        )?;
    }
    Ok(Value::none())
}

fn fs_skip_lines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let outer = interp.get_attr(&this, "outerboundary")?;
    let done = interp.get_attr(&this, "done")?;
    if !truthy(interp, &outer)? || truthy(interp, &done)? {
        return Ok(Value::none());
    }
    let outer_bytes = match outer.kind() {
        ValueKind::Bytes(b) => b.as_ref().to_vec(),
        _ => Vec::new(),
    };
    let mut next_boundary = Vec::with_capacity(2 + outer_bytes.len());
    next_boundary.extend_from_slice(b"--");
    next_boundary.extend_from_slice(&outer_bytes);
    let mut last_boundary = next_boundary.clone();
    last_boundary.extend_from_slice(b"--");

    let fp = interp.get_attr(&this, "fp")?;
    let br_val = interp.get_attr(&this, "bytes_read")?;
    let mut bytes_read = py_int(interp, &br_val)?;
    let mut last_line_lfend = true;
    loop {
        let line_val = call_method(interp, &fp, "readline", &[Value::int(1 << 16)])?;
        let line = expect_bytes(&line_val, &fp, interp)?;
        bytes_read += line.len() as i64;
        interp.assign_attr(this.clone(), "bytes_read", Value::int(bytes_read))?;
        if line.is_empty() {
            interp.assign_attr(this.clone(), "done", Value::int(-1))?;
            break;
        }
        if line.ends_with(b"--") && last_line_lfend {
            let stripped = trim_ascii_whitespace(&line);
            if stripped == next_boundary.as_slice() {
                break;
            }
            if stripped == last_boundary.as_slice() {
                interp.assign_attr(this.clone(), "done", Value::int(1))?;
                break;
            }
        }
        last_line_lfend = line.ends_with(b"\n");
    }
    Ok(Value::none())
}

fn fs_make_file(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FS_SELF, args)?;
    let this = b.take_or_none(0);
    let tempfile_mod = dep(interp, "tempfile")?;
    let bin_val = interp.get_attr(&this, "_binary_file")?;
    let is_binary = truthy(interp, &bin_val)?;
    if is_binary {
        call_method(
            interp,
            &tempfile_mod,
            "TemporaryFile",
            &[Value::string("wb+")],
        )
    } else {
        let encoding = interp.get_attr(&this, "encoding")?;
        call_method_kw(
            interp,
            &tempfile_mod,
            "TemporaryFile",
            &[Value::string("w+")],
            &[("encoding", encoding), ("newline", Value::string("\n"))],
        )
    }
}

// ---------------------------------------------------------------------------
// Test / debug printing helpers
// ---------------------------------------------------------------------------

fn print_exception_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PRINT_EXCEPTION, args)?;
    let mut exc_type = b.take_or_none(0);
    let mut exc_value = b.take_or_none(1);
    let mut exc_tb = b.take_or_none(2);
    let limit = b.take_or_none(3);

    if exc_type.is_none() {
        let sys_mod = dep(interp, "sys")?;
        let info = call_method(interp, &sys_mod, "exc_info", &[])?;
        let parts = interp.collect_iterable(&info)?;
        if parts.len() == 3 {
            exc_type = parts[0].clone();
            exc_value = parts[1].clone();
            exc_tb = parts[2].clone();
        }
    }
    let tb_mod = interp.load_module("traceback")?;
    let tb_lines = call_method(interp, &tb_mod, "format_tb", &[exc_tb, limit])?;
    let exc_lines = call_method(
        interp,
        &tb_mod,
        "format_exception_only",
        &[exc_type, exc_value],
    )?;
    let mut all_lines = interp.collect_iterable(&tb_lines)?;
    all_lines.extend(interp.collect_iterable(&exc_lines)?);

    py_print(interp, &[], &[])?;
    py_print(
        interp,
        &[Value::string("<H3>Traceback (most recent call last):</H3>")],
        &[],
    )?;
    let mut prefix = String::new();
    let last = if let Some((last_val, head)) = all_lines.split_last() {
        for item in head {
            prefix.push_str(&py_str(interp, item)?);
        }
        py_str(interp, last_val)?
    } else {
        String::new()
    };
    let esc_prefix = html_escape(interp, &prefix)?;
    let esc_last = html_escape(interp, &last)?;
    py_print(
        interp,
        &[Value::string(format!(
            "<PRE>{esc_prefix}<B>{esc_last}</B></PRE>"
        ))],
        &[],
    )?;
    Ok(Value::none())
}

fn print_environ_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PRINT_ENVIRON, args)?;
    let environ = match b.take(0) {
        Some(v) => v,
        None => default_environ(interp)?,
    };
    let raw_keys = call_method(interp, &environ, "keys", &[])?;
    let sorted_keys = builtin(interp, "sorted", &[raw_keys])?;
    let keys = interp.collect_iterable(&sorted_keys)?;

    py_print(interp, &[], &[])?;
    py_print(interp, &[Value::string("<H3>Shell Environment:</H3>")], &[])?;
    py_print(interp, &[Value::string("<DL>")], &[])?;
    for key in keys {
        let key_s = py_str(interp, &key)?;
        let val = getitem(interp, &environ, key)?;
        let val_s = py_str(interp, &val)?;
        let esc_k = html_escape(interp, &key_s)?;
        let esc_v = html_escape(interp, &val_s)?;
        py_print(
            interp,
            &[
                Value::string("<DT>"),
                Value::string(esc_k),
                Value::string("<DD>"),
                Value::string(esc_v),
            ],
            &[],
        )?;
    }
    py_print(interp, &[Value::string("</DL>")], &[])?;
    py_print(interp, &[], &[])?;
    Ok(Value::none())
}

fn print_form_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_PRINT_FORM, args)?;
    let form = b.take_or_none(0);
    let raw_keys = call_method(interp, &form, "keys", &[])?;
    let sorted_keys = builtin(interp, "sorted", &[raw_keys])?;
    let keys = interp.collect_iterable(&sorted_keys)?;

    py_print(interp, &[], &[])?;
    py_print(interp, &[Value::string("<H3>Form Contents:</H3>")], &[])?;
    if keys.is_empty() {
        py_print(interp, &[Value::string("<P>No form fields.")], &[])?;
    }
    py_print(interp, &[Value::string("<DL>")], &[])?;
    for key in keys {
        let key_s = py_str(interp, &key)?;
        let esc_k = html_escape(interp, &key_s)?;
        py_print(
            interp,
            &[Value::string(format!("<DT>{esc_k}:"))],
            &[("end", Value::string(" "))],
        )?;
        let val = getitem(interp, &form, key)?;
        let val_type = builtin(interp, "type", std::slice::from_ref(&val))?;
        let type_repr_val = builtin(interp, "repr", &[val_type])?;
        let type_repr = py_str(interp, &type_repr_val)?;
        let esc_type = html_escape(interp, &type_repr)?;
        py_print(interp, &[Value::string(format!("<i>{esc_type}</i>"))], &[])?;
        let val_repr_val = builtin(interp, "repr", &[val])?;
        let val_repr = py_str(interp, &val_repr_val)?;
        let esc_val = html_escape(interp, &val_repr)?;
        py_print(interp, &[Value::string(format!("<DD>{esc_val}"))], &[])?;
    }
    py_print(interp, &[Value::string("</DL>")], &[])?;
    py_print(interp, &[], &[])?;
    Ok(Value::none())
}

fn print_directory_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_PRINT_DIRECTORY, args)?;
    py_print(interp, &[], &[])?;
    py_print(
        interp,
        &[Value::string("<H3>Current Working Directory:</H3>")],
        &[],
    )?;
    let os_mod = dep(interp, "os")?;
    let res = try_swallow(
        || call_method(interp, &os_mod, "getcwd", &[]),
        |err| err.class_name_is("OSError"),
    )?;
    match res {
        Ok(pwd) => {
            let pwd_str = py_str(interp, &pwd)?;
            let esc = html_escape(interp, &pwd_str)?;
            py_print(interp, &[Value::string(esc)], &[])?;
        }
        Err(err) => {
            let esc = html_escape(interp, &err.to_string())?;
            py_print(
                interp,
                &[Value::string("OSError:"), Value::string(esc)],
                &[],
            )?;
        }
    }
    py_print(interp, &[], &[])?;
    Ok(Value::none())
}

fn print_arguments_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_PRINT_ARGUMENTS, args)?;
    let sys_mod = dep(interp, "sys")?;
    let argv = interp.get_attr(&sys_mod, "argv")?;
    py_print(interp, &[], &[])?;
    py_print(
        interp,
        &[Value::string("<H3>Command Line Arguments:</H3>")],
        &[],
    )?;
    py_print(interp, &[], &[])?;
    py_print(interp, &[argv], &[])?;
    py_print(interp, &[], &[])?;
    Ok(Value::none())
}

fn print_environ_usage_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_PRINT_ENVIRON_USAGE, args)?;
    py_print(interp, &[Value::string(ENVIRON_USAGE)], &[])?;
    Ok(Value::none())
}

fn test_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_TEST, args)?;
    let environ = match b.take(0) {
        Some(v) => v,
        None => default_environ(interp)?,
    };

    py_print(interp, &[Value::string("Content-type: text/html")], &[])?;
    py_print(interp, &[], &[])?;

    let sys_mod = dep(interp, "sys")?;
    let stdout = interp.get_attr(&sys_mod, "stdout")?;
    interp.assign_attr(sys_mod, "stderr", stdout)?;

    let first_try = try_swallow(
        || {
            let fs_cls = cgi_attr(interp, "FieldStorage")?;
            let form = call_pos(interp, fs_cls, &[])?;
            let m = cgi_mod(interp)?;
            call_method(interp, &m, "print_directory", &[])?;
            call_method(interp, &m, "print_arguments", &[])?;
            call_method(interp, &m, "print_form", &[form])?;
            call_method(interp, &m, "print_environ", std::slice::from_ref(&environ))?;
            call_method(interp, &m, "print_environ_usage", &[])?;
            py_print(
                interp,
                &[Value::string(
                    "<H3>What follows is a test, not an actual exception:</H3>",
                )],
                &[],
            )?;
            builtin(
                interp,
                "exec",
                &[Value::string(
                    "testing print_exception() -- <I>italics?</I>",
                )],
            )?;
            Ok(())
        },
        |_| true,
    )?;
    if let Err(err) = first_try {
        let exc_val = interp.materialize_pyerror(err)?;
        let exc_type = builtin(interp, "type", std::slice::from_ref(&exc_val))?;
        let exc_tb = interp.exception_traceback_value(&exc_val);
        let m = cgi_mod(interp)?;
        call_method(interp, &m, "print_exception", &[exc_type, exc_val, exc_tb])?;
    }

    py_print(
        interp,
        &[Value::string("<H1>Second try with a small maxlen...</H1>")],
        &[],
    )?;
    set_cgi_attr(interp, "maxlen", Value::int(50))?;
    let second_try = try_swallow(
        || {
            let fs_cls = cgi_attr(interp, "FieldStorage")?;
            let form = call_pos(interp, fs_cls, &[])?;
            let m = cgi_mod(interp)?;
            call_method(interp, &m, "print_directory", &[])?;
            call_method(interp, &m, "print_arguments", &[])?;
            call_method(interp, &m, "print_form", &[form])?;
            call_method(interp, &m, "print_environ", &[environ])?;
            Ok(())
        },
        |_| true,
    )?;
    if let Err(err) = second_try {
        let exc_val = interp.materialize_pyerror(err)?;
        let exc_type = builtin(interp, "type", std::slice::from_ref(&exc_val))?;
        let exc_tb = interp.exception_traceback_value(&exc_val);
        let m = cgi_mod(interp)?;
        call_method(interp, &m, "print_exception", &[exc_type, exc_val, exc_tb])?;
    }
    Ok(Value::none())
}

/// Load `cgi` under the `runpy` CLI warning attribution guard so
/// `runpy.run_module("cgi", ...)` matches CPython 3.12.3's warning filter
/// behavior (suppressed under default filters, emitted under `-W default`).
pub(crate) fn load_for_runpy(interp: &mut Interpreter) -> Result<Value> {
    let _guard = CgiCliMainGuard::enter();
    interp.load_module("cgi")
}

/// Entrypoint for `python -m cgi`, matching CPython 3.12.3's `Lib/cgi.py`
/// `if __name__ == '__main__': test()`.
pub(crate) fn run_main(interp: &mut Interpreter) -> Result<Value> {
    let cgi_module = load_for_runpy(interp)?;
    call_method(interp, &cgi_module, "test", &[])
}

// ---------------------------------------------------------------------------
// Module post-load initialization
// ---------------------------------------------------------------------------

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Emit PEP 594 DeprecationWarning matching CPython 3.12.3.
    // When invoked via `python -m cgi`, CPython's `warnings._deprecated(__name__,
    // remove=(3, 13))` uses `stacklevel=3`, which climbs out of `__main__` into
    // `<frozen runpy>` (`module='runpy'`) so default warning filters suppress it
    // unless warnings are explicitly enabled (e.g. `-W default`).
    let warnings_mod = interp.load_module("warnings")?;
    let dep_warn = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    if IN_CGI_CLI_MAIN.with(Cell::get) {
        let warn_explicit = interp.get_attr(&warnings_mod, "warn_explicit")?;
        call_kw(
            interp,
            warn_explicit,
            &[
                Value::string("'__main__' is deprecated and slated for removal in Python 3.13"),
                dep_warn,
                Value::string("<frozen runpy>"),
                Value::int(88),
            ],
            &[("module", Value::string("runpy"))],
        )?;
    } else {
        let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
        call_kw(
            interp,
            warn_fn,
            &[
                Value::string("'cgi' is deprecated and slated for removal in Python 3.13"),
                dep_warn,
            ],
            &[("stacklevel", Value::int(1))],
        )?;
    }

    let io_mod = interp.load_module("io")?;
    let string_io = interp.get_attr(&io_mod, "StringIO")?;
    let bytes_io = interp.get_attr(&io_mod, "BytesIO")?;
    let text_io_wrapper = interp.get_attr(&io_mod, "TextIOWrapper")?;

    let collections_abc = interp.load_module("collections.abc")?;
    let mapping = interp.get_attr(&collections_abc, "Mapping")?;

    let sys_mod = interp.load_module("sys")?;
    let os_mod = interp.load_module("os")?;
    let _ = interp.load_module("urllib.parse")?;
    let urllib_mod = interp.load_module("urllib")?;
    let email_parser = interp.load_module("email.parser")?;
    let feed_parser = interp.get_attr(&email_parser, "FeedParser")?;
    let email_message = interp.load_module("email.message")?;
    let message = interp.get_attr(&email_message, "Message")?;
    let html_mod = interp.load_module("html")?;
    let locale_mod = interp.load_module("locale")?;
    let tempfile_mod = interp.load_module("tempfile")?;

    let initlog_fn = {
        let m = module.borrow();
        m.attrs
            .get("initlog")
            .cloned()
            .unwrap_or_else(|| Value::builtin_function("cgi.initlog"))
    };

    // Set default class attributes on MiniFieldStorage and FieldStorage
    if let Some(mini_cls) = module.borrow().attrs.get("MiniFieldStorage").cloned() {
        interp.assign_attr(mini_cls.clone(), "filename", Value::none())?;
        interp.assign_attr(mini_cls.clone(), "list", Value::none())?;
        interp.assign_attr(mini_cls.clone(), "type", Value::none())?;
        interp.assign_attr(mini_cls.clone(), "file", Value::none())?;
        interp.assign_attr(
            mini_cls.clone(),
            "type_options",
            Value::dict(PyDict::default()),
        )?;
        interp.assign_attr(mini_cls.clone(), "disposition", Value::none())?;
        interp.assign_attr(
            mini_cls.clone(),
            "disposition_options",
            Value::dict(PyDict::default()),
        )?;
        interp.assign_attr(mini_cls, "headers", Value::dict(PyDict::default()))?;
    }
    if let Some(fs_cls) = module.borrow().attrs.get("FieldStorage").cloned() {
        interp.assign_attr(fs_cls.clone(), "FieldStorageClass", Value::none())?;
        interp.assign_attr(fs_cls, "bufsize", Value::int(8 * 1024))?;
    }

    let mut dst = module.borrow_mut();
    dst.insert_attr("StringIO".to_string(), string_io);
    dst.insert_attr("BytesIO".to_string(), bytes_io);
    dst.insert_attr("TextIOWrapper".to_string(), text_io_wrapper);
    dst.insert_attr("Mapping".to_string(), mapping);
    dst.insert_attr("sys".to_string(), sys_mod);
    dst.insert_attr("os".to_string(), os_mod);
    dst.insert_attr("urllib".to_string(), urllib_mod);
    dst.insert_attr("FeedParser".to_string(), feed_parser);
    dst.insert_attr("Message".to_string(), message);
    dst.insert_attr("html".to_string(), html_mod);
    dst.insert_attr("locale".to_string(), locale_mod);
    dst.insert_attr("tempfile".to_string(), tempfile_mod);
    dst.insert_attr("warnings".to_string(), warnings_mod);
    dst.insert_attr("logfile".to_string(), Value::string(""));
    dst.insert_attr("logfp".to_string(), Value::none());
    dst.insert_attr("log".to_string(), initlog_fn);
    dst.insert_attr("maxlen".to_string(), Value::int(0));
    Ok(())
}

// ---------------------------------------------------------------------------
// Module definition
// ---------------------------------------------------------------------------

pyrust_module! {
    constants {
        "__doc__" => Value::string(CGI_DOC),
        "__version__" => Value::string("2.6"),
        "__all__" => Value::list(vec![
            Value::string("MiniFieldStorage"),
            Value::string("FieldStorage"),
            Value::string("parse"),
            Value::string("parse_multipart"),
            Value::string("parse_header"),
            Value::string("test"),
            Value::string("print_exception"),
            Value::string("print_environ"),
            Value::string("print_form"),
            Value::string("print_directory"),
            Value::string("print_arguments"),
            Value::string("print_environ_usage"),
        ]),
    }

    fn initlog(args) -> Result<Value> {
        initlog_impl(_interp, args)
    }

    fn dolog(args) -> Result<Value> {
        dolog_impl(_interp, args)
    }

    fn nolog(args) -> Result<Value> {
        let _ = _interp;
        nolog_impl(args)
    }

    fn closelog(args) -> Result<Value> {
        closelog_impl(_interp, args)
    }

    fn parse(args) -> Result<Value> {
        parse_impl(_interp, args)
    }

    fn parse_multipart(args) -> Result<Value> {
        parse_multipart_impl(_interp, args)
    }

    fn _parseparam(args) -> Result<Value> {
        let mut b = args::bind(&SIG_PARSEPARAM, args)?;
        let s = b.take_or_none(0);
        let text = s.as_str().ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!("expected str, got {}", value_type_name_str(&s)),
            )
        })?;
        let parts: Vec<Value> = parseparam_vec(text)
            .into_iter()
            .map(Value::string)
            .collect();
        builtin(_interp, "iter", &[Value::list(parts)])
    }

    fn parse_header(args) -> Result<Value> {
        let mut b = args::bind(&SIG_PARSE_HEADER, args)?;
        let line = b.take_or_none(0);
        let text = line.as_str().ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!("can only concatenate str (not \"{}\") to str", value_type_name_str(&line)),
            )
        })?;
        let (key, pdict) = parse_header_rs(text);
        Ok(Value::tuple(vec![Value::string(key), Value::dict(pdict)]))
    }

    fn valid_boundary(args) -> Result<Value> {
        valid_boundary_impl(_interp, args)
    }

    fn test(args) -> Result<Value> {
        test_impl(_interp, args)
    }

    fn print_exception(args) -> Result<Value> {
        print_exception_impl(_interp, args)
    }

    fn print_environ(args) -> Result<Value> {
        print_environ_impl(_interp, args)
    }

    fn print_form(args) -> Result<Value> {
        print_form_impl(_interp, args)
    }

    fn print_directory(args) -> Result<Value> {
        print_directory_impl(_interp, args)
    }

    fn print_arguments(args) -> Result<Value> {
        print_arguments_impl(_interp, args)
    }

    fn print_environ_usage(args) -> Result<Value> {
        print_environ_usage_impl(_interp, args)
    }

    class MiniFieldStorage {
        fn __init__(args) -> Result<Value> {
            mini_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            mini_repr(_interp, args)
        }
    }

    class FieldStorage {
        fn __init__(args) -> Result<Value> {
            fs_init(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            fs_del(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            let _ = _interp;
            fs_enter(args)
        }

        fn __exit__(args) -> Result<Value> {
            fs_exit(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            fs_repr(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            fs_iter(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            fs_getattr(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            fs_getitem(_interp, args)
        }

        fn getvalue(args) -> Result<Value> {
            fs_getvalue(_interp, args)
        }

        fn getfirst(args) -> Result<Value> {
            fs_getfirst(_interp, args)
        }

        fn getlist(args) -> Result<Value> {
            fs_getlist(_interp, args)
        }

        fn keys(args) -> Result<Value> {
            fs_keys(_interp, args)
        }

        fn __contains__(args) -> Result<Value> {
            fs_contains(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            fs_len(_interp, args)
        }

        fn __bool__(args) -> Result<Value> {
            fs_bool(_interp, args)
        }

        fn read_urlencoded(args) -> Result<Value> {
            fs_read_urlencoded(_interp, args)
        }

        fn read_multi(args) -> Result<Value> {
            fs_read_multi(_interp, args)
        }

        fn read_single(args) -> Result<Value> {
            fs_read_single(_interp, args)
        }

        fn read_binary(args) -> Result<Value> {
            fs_read_binary(_interp, args)
        }

        fn read_lines(args) -> Result<Value> {
            fs_read_lines(_interp, args)
        }

        fn _FieldStorage__write(args) -> Result<Value> {
            fs_write(_interp, args)
        }

        fn read_lines_to_eof(args) -> Result<Value> {
            fs_read_lines_to_eof(_interp, args)
        }

        fn read_lines_to_outerboundary(args) -> Result<Value> {
            fs_read_lines_to_outerboundary(_interp, args)
        }

        fn skip_lines(args) -> Result<Value> {
            fs_skip_lines(_interp, args)
        }

        fn make_file(args) -> Result<Value> {
            fs_make_file(_interp, args)
        }
    }
}
