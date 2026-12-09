// `nntplib` module — 100% native-Rust Python 3.12.3 PEP 594 legacy NNTP and
// NNTP-over-SSL client implementation built over `socket` and `ssl`
// (issue #3999).
//
// Reference: CPython 3.12.3 `Lib/nntplib.py` (RFC 977, RFC 2980, RFC 3977,
// RFC 4642).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{call_kw, getattr_opt, hasattr, is_exception, swallow};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBytesLike, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, lookup_exc_class, render_value_repr,
};
use crate::value::{PyDict, PyKey, PyModule, PySet, Value, ValueKind};

const NNTP_PORT_VAL: i64 = 119;
const NNTP_SSL_PORT_VAL: i64 = 563;
const MAXLINE_VAL: i64 = 2048;
const CRLF_BYTES: &[u8] = b"\r\n";

const LONGRESP_CODES: &[&str] = &[
    "100", // HELP
    "101", // CAPABILITIES
    "211", // LISTGROUP
    "215", // LIST
    "220", // ARTICLE
    "221", // HEAD, XHDR
    "222", // BODY
    "224", // OVER, XOVER
    "225", // HDR
    "230", // NEWNEWS
    "231", // NEWGROUPS
    "282", // XGTITLE
];

const DEFAULT_OVERVIEW_FMT: &[&str] = &[
    "subject",
    "from",
    "date",
    "message-id",
    "references",
    ":bytes",
    ":lines",
];

// ── Shared helpers ───────────────────────────────────────────────────────────

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(interp: &mut Interpreter, obj: &Value, name: &str, args: &[Value]) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_pos(interp, m, args)
}

fn call_method_kw(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_kw(interp, m, pos, kw)
}

fn py_getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    call_method(interp, obj, "__getitem__", &[key])
}

fn del_attr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<()> {
    let _ = call_pos(
        interp,
        Value::builtin_function("delattr"),
        &[obj.clone(), Value::string(name)],
    )?;
    Ok(())
}

fn global_default_timeout(interp: &mut Interpreter) -> Result<Value> {
    let sock_mod = interp.load_module("socket")?;
    interp.get_attr(&sock_mod, "_GLOBAL_DEFAULT_TIMEOUT")
}

fn get_module_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("nntplib")?;
    interp.get_attr(&m, name)
}

fn audit_event(interp: &mut Interpreter, event: &str, args: &[Value]) -> Result<()> {
    let sys_mod = interp.load_module("sys")?;
    let audit_fn = interp.get_attr(&sys_mod, "audit")?;
    let mut full = Vec::with_capacity(args.len() + 1);
    full.push(Value::string(event));
    full.extend(args.iter().cloned());
    let _ = call_pos(interp, audit_fn, &full)?;
    Ok(())
}

fn value_to_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if let Some(s) = val.as_str() {
        return Ok(s.to_string());
    }
    let sv = call_pos(
        interp,
        Value::builtin_function("str"),
        std::slice::from_ref(val),
    )?;
    Ok(sv.as_str().unwrap_or_default().to_string())
}

fn print_debug(interp: &mut Interpreter, tag: &str, val: &Value) -> Result<()> {
    let r = render_value_repr(interp, val)?;
    call_pos(
        interp,
        Value::builtin_function("print"),
        &[Value::string(tag), Value::string(r)],
    )?;
    Ok(())
}

fn raise_nntp_error(interp: &mut Interpreter, cls_name: &str, msg: &str) -> PyError {
    if let Ok(m) = interp.load_module("nntplib")
        && let Ok(cls) = interp.get_attr(&m, cls_name)
        && let Ok(inst) = call_pos(interp, cls, &[Value::string(msg)])
    {
        return PyError::raised(inst);
    }
    PyError::named("Exception", msg)
}

fn err_matches_nntp_class(
    interp: &mut Interpreter,
    err: &PyError,
    cls_name: &str,
) -> Option<Value> {
    let m = interp.load_module("nntplib").ok()?;
    let cls_val = interp.get_attr(&m, cls_name).ok()?;
    let ValueKind::PyClass(target_cls) = cls_val.kind() else {
        return None;
    };
    let exc = interp.materialize_pyerror(err.clone()).ok()?;
    let ValueKind::PyInstance(inst) = exc.kind() else {
        return None;
    };
    let exc_cls = Rc::clone(&inst.borrow().class);
    if class_is_subclass_of(&exc_cls, target_cls) {
        Some(exc)
    } else {
        None
    }
}

fn restore_error_frames(saved: Option<Vec<pyrust_core::FrameInfo>>) {
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
}

fn save_error_frames() -> Option<Vec<pyrust_core::FrameInfo>> {
    (pyrust_core::captured_error_frames_len() > 0).then(pyrust_core::clone_captured_error_frames)
}

fn value_to_bytes_vec(interp: &mut Interpreter, v: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(b) = v.kind() {
        return Ok(b.as_ref().clone());
    }
    let b = call_pos(
        interp,
        Value::builtin_function("bytes"),
        std::slice::from_ref(v),
    )?;
    match b.kind() {
        ValueKind::Bytes(bs) => Ok(bs.as_ref().clone()),
        _ => Ok(Vec::new()),
    }
}

fn is_instance_of_class(interp: &mut Interpreter, obj: &Value, cls: &Value) -> Result<bool> {
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls.clone()],
    )?;
    interp.truthy_value(&res)
}

fn check_date_arg(interp: &mut Interpreter, date: &Value) -> Result<()> {
    let dt_mod = interp.load_module("datetime")?;
    let date_cls = interp.get_attr(&dt_mod, "date")?;
    if !is_instance_of_class(interp, date, &date_cls)? {
        let cls = interp.get_attr(date, "__class__")?;
        let cls_name = interp.get_attr(&cls, "__name__")?;
        let name_str = value_to_str(interp, &cls_name)?;
        return Err(PyError::named(
            "TypeError",
            format!(
                "the date parameter must be a date or datetime object, not '{:<40}'",
                name_str
            ),
        ));
    }
    Ok(())
}

// ── Module-level helper implementations ──────────────────────────────────────

fn decode_header_impl(interp: &mut Interpreter, header_str: Value) -> Result<Value> {
    let email_decode = get_module_attr(interp, "_email_decode_header")?;
    let decoded = call_pos(interp, email_decode, &[header_str])?;
    let pairs = interp.collect_iterable(&decoded)?;
    let mut out = String::new();
    for pair in pairs {
        let items = interp.collect_iterable(&pair)?;
        if items.len() < 2 {
            continue;
        }
        let v = &items[0];
        let enc = &items[1];
        if matches!(v.kind(), ValueKind::Bytes(_)) {
            let codec = if interp.truthy_value(enc)? {
                enc.clone()
            } else {
                Value::string("ascii")
            };
            let s = call_method(interp, v, "decode", &[codec])?;
            out.push_str(s.as_str().unwrap_or_default());
        } else {
            out.push_str(&value_to_str(interp, v)?);
        }
    }
    Ok(Value::string(out))
}

fn parse_overview_fmt_impl(interp: &mut Interpreter, lines_val: Value) -> Result<Value> {
    let lines = interp.collect_iterable(&lines_val)?;
    let alts = get_module_attr(interp, "_OVERVIEW_FMT_ALTERNATIVES")?;
    let mut fmt_names: Vec<String> = Vec::with_capacity(lines.len());
    for line_val in lines {
        let line = value_to_str(interp, &line_val)?;
        if line.is_empty() {
            return Err(PyError::named("IndexError", "string index out of range"));
        }
        let mut name = if let Some(rest) = line.strip_prefix(':') {
            let head = rest.split_once(':').map_or(rest, |(h, _)| h);
            format!(":{head}")
        } else {
            line.split_once(':')
                .map_or(line.as_str(), |(h, _)| h)
                .to_string()
        };
        name = name.to_lowercase();
        let mapped = call_method(
            interp,
            &alts,
            "get",
            &[Value::string(&name), Value::string(&name)],
        )?;
        fmt_names.push(value_to_str(interp, &mapped)?);
    }
    if fmt_names.len() < DEFAULT_OVERVIEW_FMT.len() {
        return Err(raise_nntp_error(
            interp,
            "NNTPDataError",
            "LIST OVERVIEW.FMT response too short",
        ));
    }
    for (got, expected) in fmt_names.iter().zip(DEFAULT_OVERVIEW_FMT.iter()) {
        if got != expected {
            return Err(raise_nntp_error(
                interp,
                "NNTPDataError",
                "LIST OVERVIEW.FMT redefines default fields",
            ));
        }
    }
    Ok(Value::list(
        fmt_names.into_iter().map(Value::string).collect(),
    ))
}

fn parse_overview_impl(
    interp: &mut Interpreter,
    lines_val: Value,
    fmt_val: Value,
) -> Result<Value> {
    let lines = interp.collect_iterable(&lines_val)?;
    let fmt_items = interp.collect_iterable(&fmt_val)?;
    let fmt: Vec<String> = fmt_items
        .iter()
        .map(|v| value_to_str(interp, v))
        .collect::<Result<Vec<_>>>()?;
    let n_defaults = DEFAULT_OVERVIEW_FMT.len();
    let mut overview = Vec::with_capacity(lines.len());

    for line_val in lines {
        let line = value_to_str(interp, &line_val)?;
        let mut parts = line.split('\t');
        let art_str = parts.next().unwrap_or("");
        let art_num_val = call_pos(
            interp,
            Value::builtin_function("int"),
            &[Value::string(art_str)],
        )?;
        let mut fields = PyDict::default();
        for (i, token) in parts.enumerate() {
            if i >= fmt.len() {
                continue;
            }
            let field_name = &fmt[i];
            let is_metadata = field_name.starts_with(':');
            let token_val = if i >= n_defaults && !is_metadata {
                let h = format!("{field_name}: ");
                if !token.is_empty() {
                    let prefix_chars = h.chars().count();
                    let tok_prefix: String = token.chars().take(prefix_chars).collect();
                    if tok_prefix.to_lowercase() != h {
                        return Err(raise_nntp_error(
                            interp,
                            "NNTPDataError",
                            "OVER/XOVER response doesn't include names of additional headers",
                        ));
                    }
                    let rest: String = token.chars().skip(prefix_chars).collect();
                    Value::string(rest)
                } else {
                    Value::none()
                }
            } else {
                Value::string(token)
            };
            fields.insert(PyKey::str_from(field_name), token_val);
        }
        overview.push(Value::tuple(vec![art_num_val, Value::dict(fields)]));
    }

    Ok(Value::list(overview))
}

fn parse_py_int(interp: &mut Interpreter, s: &str) -> Result<i64> {
    let v = call_pos(interp, Value::builtin_function("int"), &[Value::string(s)])?;
    v.as_int()
        .ok_or_else(|| PyError::named("ValueError", format!("invalid integer: {s}")))
}

fn slice_chars(s: &str, start: isize, end: Option<isize>) -> String {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len() as isize;
    let resolve = |idx: isize| -> usize {
        let adjusted = if idx < 0 { len + idx } else { idx };
        adjusted.clamp(0, len) as usize
    };
    let s_idx = resolve(start);
    let e_idx = end.map_or(chars.len(), resolve);
    if s_idx >= e_idx {
        String::new()
    } else {
        chars[s_idx..e_idx].iter().collect()
    }
}

fn parse_datetime_impl(
    interp: &mut Interpreter,
    date_str: &str,
    time_str: Option<&str>,
) -> Result<Value> {
    let (d_str, t_str) = match time_str {
        Some(t) => (date_str.to_string(), t.to_string()),
        None => (
            slice_chars(date_str, 0, Some(-6)),
            slice_chars(date_str, -6, None),
        ),
    };
    let hours = parse_py_int(interp, &slice_chars(&t_str, 0, Some(2)))?;
    let minutes = parse_py_int(interp, &slice_chars(&t_str, 2, Some(4)))?;
    let seconds = parse_py_int(interp, &slice_chars(&t_str, 4, None))?;
    let mut year = parse_py_int(interp, &slice_chars(&d_str, 0, Some(-4)))?;
    let month = parse_py_int(interp, &slice_chars(&d_str, -4, Some(-2)))?;
    let day = parse_py_int(interp, &slice_chars(&d_str, -2, None))?;
    if year < 70 {
        year += 2000;
    } else if year < 100 {
        year += 1900;
    }
    let dt_mod = interp.load_module("datetime")?;
    let dt_cls = interp.get_attr(&dt_mod, "datetime")?;
    call_pos(
        interp,
        dt_cls,
        &[
            Value::int(year),
            Value::int(month),
            Value::int(day),
            Value::int(hours),
            Value::int(minutes),
            Value::int(seconds),
        ],
    )
}

fn unparse_datetime_impl(interp: &mut Interpreter, dt: &Value, legacy: bool) -> Result<Value> {
    let dt_mod = interp.load_module("datetime")?;
    let dt_cls = interp.get_attr(&dt_mod, "datetime")?;
    let is_dt = is_instance_of_class(interp, dt, &dt_cls)?;
    let time_str = if !is_dt {
        "000000".to_string()
    } else {
        let hour = interp.get_attr(dt, "hour")?.as_int().unwrap_or(0);
        let minute = interp.get_attr(dt, "minute")?.as_int().unwrap_or(0);
        let second = interp.get_attr(dt, "second")?.as_int().unwrap_or(0);
        format!("{hour:02}{minute:02}{second:02}")
    };
    let mut y = interp.get_attr(dt, "year")?.as_int().unwrap_or(0);
    let month = interp.get_attr(dt, "month")?.as_int().unwrap_or(0);
    let day = interp.get_attr(dt, "day")?.as_int().unwrap_or(0);
    let date_str = if legacy {
        y %= 100;
        format!("{y:02}{month:02}{day:02}")
    } else {
        format!("{y:04}{month:02}{day:02}")
    };
    Ok(Value::tuple(vec![
        Value::string(date_str),
        Value::string(time_str),
    ]))
}

fn encrypt_on_impl(
    interp: &mut Interpreter,
    sock: Value,
    context: Value,
    hostname: Value,
) -> Result<Value> {
    let ctx = if context.is_none() {
        let ssl_mod = interp.load_module("ssl")?;
        let mk = interp.get_attr(&ssl_mod, "_create_stdlib_context")?;
        call_pos(interp, mk, &[])?
    } else {
        context
    };
    call_method_kw(
        interp,
        &ctx,
        "wrap_socket",
        &[sock],
        &[("server_hostname", hostname)],
    )
}

// ── NNTP shared internal helpers ─────────────────────────────────────────────

fn nntp_create_socket_impl(
    interp: &mut Interpreter,
    self_val: &Value,
    timeout: Value,
) -> Result<Value> {
    if !timeout.is_none() && !interp.truthy_value(&timeout)? {
        return Err(PyError::named(
            "ValueError",
            "Non-blocking socket (timeout=0) is not supported",
        ));
    }
    let host = interp.get_attr(self_val, "host")?;
    let port = interp.get_attr(self_val, "port")?;
    audit_event(
        interp,
        "nntplib.connect",
        &[self_val.clone(), host.clone(), port.clone()],
    )?;
    let sock_mod = interp.load_module("socket")?;
    let create_conn = interp.get_attr(&sock_mod, "create_connection")?;
    call_pos(
        interp,
        create_conn,
        &[Value::tuple(vec![host, port]), timeout],
    )
}

#[allow(clippy::too_many_arguments)]
fn nntp_init_impl(
    interp: &mut Interpreter,
    self_val: &Value,
    host: Value,
    port: Value,
    user: Value,
    password: Value,
    readermode: Value,
    usenetrc: Value,
    timeout: Value,
) -> Result<()> {
    interp.assign_attr(self_val.clone(), "host", host)?;
    interp.assign_attr(self_val.clone(), "port", port)?;
    let sock = call_method(interp, self_val, "_create_socket", &[timeout])?;
    interp.assign_attr(self_val.clone(), "sock", sock.clone())?;
    interp.assign_attr(self_val.clone(), "file", Value::none())?;

    let init_res: Result<()> = (|| {
        let file = call_method(interp, &sock, "makefile", &[Value::string("rwb")])?;
        interp.assign_attr(self_val.clone(), "file", file)?;
        call_method(interp, self_val, "_base_init", &[readermode])?;
        if interp.truthy_value(&user)? || interp.truthy_value(&usenetrc)? {
            call_method(interp, self_val, "login", &[user, password, usenetrc])?;
        }
        Ok(())
    })();

    if let Err(err) = init_res {
        let _ = swallow(|| {
            let f = interp.get_attr(self_val, "file")?;
            if interp.truthy_value(&f)? {
                call_method(interp, &f, "close", &[])?;
            }
            Ok(())
        });
        let _ = swallow(|| call_method(interp, &sock, "close", &[]));
        return Err(err);
    }
    Ok(())
}

fn nntp_xhdr_impl(
    interp: &mut Interpreter,
    self_val: &Value,
    hdr: &str,
    spec: Value,
    file: Value,
) -> Result<Value> {
    let spec_str = value_to_str(interp, &spec)?;
    let cmd = format!("XHDR {hdr} {spec_str}");
    let pair = call_method(
        interp,
        self_val,
        "_longcmdstring",
        &[Value::string(cmd), file],
    )?;
    let resp = py_getitem(interp, &pair, Value::int(0))?;
    let lines_val = py_getitem(interp, &pair, Value::int(1))?;
    let lines = interp.collect_iterable(&lines_val)?;

    let re_mod = interp.load_module("re")?;
    let compile_fn = interp.get_attr(&re_mod, "compile")?;
    let pat = call_pos(interp, compile_fn, &[Value::string(r"^([0-9]+) ?(.*)\n?")])?;

    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let m = call_method(interp, &pat, "match", std::slice::from_ref(&line))?;
        if interp.truthy_value(&m)? {
            let grp = call_method(interp, &m, "group", &[Value::int(1), Value::int(2)])?;
            out.push(grp);
        } else {
            out.push(line);
        }
    }
    Ok(Value::tuple(vec![resp, Value::list(out)]))
}

fn nntp_getdescriptions_impl(
    interp: &mut Interpreter,
    self_val: &Value,
    group_pattern: &str,
    return_all: bool,
) -> Result<Value> {
    let re_mod = interp.load_module("re")?;
    let compile_fn = interp.get_attr(&re_mod, "compile")?;
    let line_pat = call_pos(
        interp,
        compile_fn,
        &[Value::string(r"^(?P<group>[^ \t]+)[ \t]+(.*)$")],
    )?;

    let mut pair = call_method(
        interp,
        self_val,
        "_longcmdstring",
        &[Value::string(format!("LIST NEWSGROUPS {group_pattern}"))],
    )?;
    let mut resp = py_getitem(interp, &pair, Value::int(0))?;
    let mut lines_val = py_getitem(interp, &pair, Value::int(1))?;
    if !resp.as_str().unwrap_or_default().starts_with("215") {
        pair = call_method(
            interp,
            self_val,
            "_longcmdstring",
            &[Value::string(format!("XGTITLE {group_pattern}"))],
        )?;
        resp = py_getitem(interp, &pair, Value::int(0))?;
        lines_val = py_getitem(interp, &pair, Value::int(1))?;
    }

    let lines = interp.collect_iterable(&lines_val)?;
    let mut groups = PyDict::default();
    for raw_line in lines {
        let stripped = call_method(interp, &raw_line, "strip", &[])?;
        let m = call_method(interp, &line_pat, "search", &[stripped])?;
        if interp.truthy_value(&m)? {
            let pair_gd = call_method(interp, &m, "group", &[Value::int(1), Value::int(2)])?;
            let name = py_getitem(interp, &pair_gd, Value::int(0))?;
            let desc = py_getitem(interp, &pair_gd, Value::int(1))?;
            if !return_all {
                return Ok(desc);
            }
            let name_str = value_to_str(interp, &name)?;
            groups.insert(PyKey::str_from(name_str), desc);
        }
    }
    if return_all {
        Ok(Value::tuple(vec![resp, Value::dict(groups)]))
    } else {
        Ok(Value::string(""))
    }
}

fn nntp_post_impl(
    interp: &mut Interpreter,
    self_val: &Value,
    command: &str,
    data: Value,
) -> Result<Value> {
    let resp = call_method(interp, self_val, "_shortcmd", &[Value::string(command)])?;
    if !resp.as_str().unwrap_or_default().starts_with('3') {
        return Err(raise_nntp_error(
            interp,
            "NNTPReplyError",
            resp.as_str().unwrap_or_default(),
        ));
    }
    let is_bytes_like = if matches!(data.kind(), ValueKind::Bytes(_)) {
        true
    } else {
        let builtins = interp.load_module("builtins")?;
        let ba_cls = interp.get_attr(&builtins, "bytearray")?;
        is_instance_of_class(interp, &data, &ba_cls)?
    };
    let lines_iter = if is_bytes_like {
        call_method(interp, &data, "splitlines", &[])?
    } else {
        data
    };
    let lines = interp.collect_iterable(&lines_iter)?;
    let file = interp.get_attr(self_val, "file")?;
    for line_val in lines {
        let raw = value_to_bytes_vec(interp, &line_val)?;
        let mut out = if raw.ends_with(CRLF_BYTES) {
            raw
        } else {
            let mut end = raw.len();
            while end > 0 && (raw[end - 1] == b'\r' || raw[end - 1] == b'\n') {
                end -= 1;
            }
            let mut buf = Vec::with_capacity(end + 2);
            buf.extend_from_slice(&raw[..end]);
            buf.extend_from_slice(CRLF_BYTES);
            buf
        };
        if out.starts_with(b".") {
            out.insert(0, b'.');
        }
        call_method(interp, &file, "write", &[Value::bytes(out)])?;
    }
    call_method(interp, &file, "write", &[Value::bytes(b".\r\n".to_vec())])?;
    call_method(interp, &file, "flush", &[])?;
    call_method(interp, self_val, "_getresp", &[])
}

// ── Post-load initialization ─────────────────────────────────────────────────

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Emit PEP 594 DeprecationWarning matching CPython 3.12.3:
    //   warnings._deprecated(__name__, remove=(3, 13))
    let warnings = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings, "warn")?;
    let dep = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("'nntplib' is deprecated and slated for removal in Python 3.13"),
            dep,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    let re_mod = interp.load_module("re")?;
    let socket_mod = interp.load_module("socket")?;
    let collections_mod = interp.load_module("collections")?;
    let datetime_mod = interp.load_module("datetime")?;
    let sys_mod = interp.load_module("sys")?;
    let ssl_mod = interp.load_module("ssl")?;
    let email_header_mod = interp.load_module("email.header")?;
    let email_decode_header = interp.get_attr(&email_header_mod, "decode_header")?;
    let global_timeout = interp.get_attr(&socket_mod, "_GLOBAL_DEFAULT_TIMEOUT")?;

    // Build GroupInfo and ArticleInfo via collections.namedtuple matching CPython 3.12.3.
    let nt_factory = interp.get_attr(&collections_mod, "namedtuple")?;
    let group_info = call_kw(
        interp,
        nt_factory.clone(),
        &[
            Value::string("GroupInfo"),
            Value::list(vec![
                Value::string("group"),
                Value::string("last"),
                Value::string("first"),
                Value::string("flag"),
            ]),
        ],
        &[("module", Value::string("nntplib"))],
    )?;
    let article_info = call_kw(
        interp,
        nt_factory,
        &[
            Value::string("ArticleInfo"),
            Value::list(vec![
                Value::string("number"),
                Value::string("message_id"),
                Value::string("lines"),
            ]),
        ],
        &[("module", Value::string("nntplib"))],
    )?;

    // Build _LONGRESP set and _OVERVIEW_FMT_ALTERNATIVES dict.
    let mut longresp = PySet::default();
    for code in LONGRESP_CODES {
        longresp.insert(PyKey::str_from(*code));
    }
    let mut overview_alts = PyDict::default();
    overview_alts.insert(PyKey::str_from("bytes"), Value::string(":bytes"));
    overview_alts.insert(PyKey::str_from("lines"), Value::string(":lines"));

    // Alias `NNTP.debug = NNTP.set_debuglevel` (same function object).
    if let Some(nntp_val) = module.borrow().attrs.get("NNTP").cloned()
        && let ValueKind::PyClass(nntp_rc) = nntp_val.kind()
    {
        let set_dbg = nntp_rc.borrow().attrs.get("set_debuglevel").cloned();
        if let Some(fn_val) = set_dbg {
            nntp_rc
                .borrow_mut()
                .attrs
                .insert("debug".to_string(), fn_val);
        }
    }

    let mut dst = module.borrow_mut();
    dst.insert_attr("re".to_string(), re_mod);
    dst.insert_attr("socket".to_string(), socket_mod);
    dst.insert_attr("collections".to_string(), collections_mod);
    dst.insert_attr("datetime".to_string(), datetime_mod);
    dst.insert_attr("sys".to_string(), sys_mod);
    dst.insert_attr("warnings".to_string(), warnings);
    dst.insert_attr("ssl".to_string(), ssl_mod);
    dst.insert_attr("_have_ssl".to_string(), Value::bool_(true));
    dst.insert_attr("_email_decode_header".to_string(), email_decode_header);
    dst.insert_attr("_GLOBAL_DEFAULT_TIMEOUT".to_string(), global_timeout);
    dst.insert_attr("_LONGRESP".to_string(), Value::set(longresp));
    dst.insert_attr(
        "_OVERVIEW_FMT_ALTERNATIVES".to_string(),
        Value::dict(overview_alts),
    );
    dst.insert_attr("GroupInfo".to_string(), group_info);
    dst.insert_attr("ArticleInfo".to_string(), article_info);
    Ok(())
}

// ── Native module definition ─────────────────────────────────────────────────

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![
            Value::string("NNTP"),
            Value::string("NNTPError"),
            Value::string("NNTPReplyError"),
            Value::string("NNTPTemporaryError"),
            Value::string("NNTPPermanentError"),
            Value::string("NNTPProtocolError"),
            Value::string("NNTPDataError"),
            Value::string("decode_header"),
            Value::string("NNTP_SSL"),
        ]),
        "_MAXLINE" => Value::int(MAXLINE_VAL),
        "NNTP_PORT" => Value::int(NNTP_PORT_VAL),
        "NNTP_SSL_PORT" => Value::int(NNTP_SSL_PORT_VAL),
        "_DEFAULT_OVERVIEW_FMT" => Value::list(
            DEFAULT_OVERVIEW_FMT.iter().map(|s| Value::string(*s)).collect()
        ),
        "_CRLF" => Value::bytes(CRLF_BYTES.to_vec()),
    }

    // ── Exception hierarchy ──────────────────────────────────────────────────

    class NNTPError("Exception") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "args", Value::tuple(args.to_vec()))?;
            let resp = args
                .first()
                .cloned()
                .unwrap_or_else(|| Value::string("No response given"));
            _interp.assign_attr(self_val.0.clone(), "response", resp)?;
            Ok(Value::none())
        }
    }

    class NNTPReplyError("NNTPError") {}
    class NNTPTemporaryError("NNTPError") {}
    class NNTPPermanentError("NNTPError") {}
    class NNTPProtocolError("NNTPError") {}
    class NNTPDataError("NNTPError") {}

    // ── Module-level helper functions ────────────────────────────────────────

    fn decode_header(header_str: PyValue) -> Result<Value> {
        decode_header_impl(_interp, header_str.0)
    }

    fn _parse_overview_fmt(lines: PyValue) -> Result<Value> {
        parse_overview_fmt_impl(_interp, lines.0)
    }

    fn _parse_overview(
        lines: PyValue,
        fmt: PyValue,
        #[default(OptionalArg::Omitted)] _data_process_func: OptValueRef<'_>,
    ) -> Result<Value> {
        parse_overview_impl(_interp, lines.0, fmt.0)
    }

    fn _parse_datetime(
        date_str: PyStr<'_>,
        #[default(OptionalArg::Omitted)] time_str: OptValueRef<'_>,
    ) -> Result<Value> {
        let t_opt = match time_str.as_value() {
            Some(v) if !v.is_none() => Some(value_to_str(_interp, v)?),
            _ => None,
        };
        parse_datetime_impl(_interp, &date_str.0, t_opt.as_deref())
    }

    fn _unparse_datetime(
        dt: PyValue,
        #[default(OptionalArg::Omitted)] legacy: OptValueRef<'_>,
    ) -> Result<Value> {
        let is_legacy = match legacy.as_value() {
            Some(v) => _interp.truthy_value(v)?,
            None => false,
        };
        unparse_datetime_impl(_interp, &dt.0, is_legacy)
    }

    fn _encrypt_on(sock: PyValue, context: PyValue, hostname: PyValue) -> Result<Value> {
        encrypt_on_impl(_interp, sock.0, context.0, hostname.0)
    }

    // ── NNTP ─────────────────────────────────────────────────────────────────

    class NNTP {
        constants {
            "encoding" => Value::string("utf-8"),
            "errors" => Value::string("surrogateescape"),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            host: PyValue,
            #[default(OptionalArg::Omitted)] port: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] user: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] password: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] readermode: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] usenetrc: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let port_val = match port.as_value() {
                Some(v) => v.clone(),
                None => Value::int(NNTP_PORT_VAL),
            };
            let user_val = user.as_value().cloned().unwrap_or_else(Value::none);
            let password_val = password.as_value().cloned().unwrap_or_else(Value::none);
            let readermode_val = readermode.as_value().cloned().unwrap_or_else(Value::none);
            let usenetrc_val = usenetrc
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::bool_(false));
            let timeout_val = match timeout.as_value() {
                Some(v) => v.clone(),
                None => global_default_timeout(_interp)?,
            };
            nntp_init_impl(
                _interp,
                self_val.0,
                host.0,
                port_val,
                user_val,
                password_val,
                readermode_val,
                usenetrc_val,
                timeout_val,
            )?;
            Ok(Value::none())
        }

        fn _base_init(
            #[positional_only] self_val: PyValueRef<'_>,
            readermode: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "debugging", Value::int(0))?;
            let welcome = call_method(_interp, self_val.0, "_getresp", &[])?;
            _interp.assign_attr(self_val.0.clone(), "welcome", welcome)?;
            _interp.assign_attr(self_val.0.clone(), "_caps", Value::none())?;
            call_method(_interp, self_val.0, "getcapabilities", &[])?;

            _interp.assign_attr(
                self_val.0.clone(),
                "readermode_afterauth",
                Value::bool_(false),
            )?;
            if _interp.truthy_value(&readermode.0)? {
                let caps = _interp.get_attr(self_val.0, "_caps")?;
                let has_reader = _interp.eval_binary(
                    Value::string("READER"),
                    BinaryOp::In,
                    caps,
                )?;
                if !_interp.truthy_value(&has_reader)? {
                    call_method(_interp, self_val.0, "_setreadermode", &[])?;
                    let after_auth = _interp.get_attr(self_val.0, "readermode_afterauth")?;
                    if !_interp.truthy_value(&after_auth)? {
                        _interp.assign_attr(self_val.0.clone(), "_caps", Value::none())?;
                        call_method(_interp, self_val.0, "getcapabilities", &[])?;
                    }
                }
            }

            _interp.assign_attr(self_val.0.clone(), "tls_on", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "authenticated", Value::bool_(false))?;
            Ok(Value::none())
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            if hasattr(_interp, self_val.0, "file")? {
                let saved = save_error_frames();
                let quit_res = call_method(_interp, self_val.0, "quit", &[]);
                let final_res = match quit_res {
                    Ok(_) => Ok(()),
                    Err(err)
                        if is_exception(_interp, &err, "OSError")
                            || is_exception(_interp, &err, "EOFError") =>
                    {
                        restore_error_frames(saved);
                        Ok(())
                    }
                    Err(err) => Err(err),
                };
                if hasattr(_interp, self_val.0, "file")? {
                    call_method(_interp, self_val.0, "_close", &[])?;
                }
                final_res?;
            }
            Ok(Value::none())
        }

        fn _create_socket(
            #[positional_only] self_val: PyValueRef<'_>,
            timeout: PyValue,
        ) -> Result<Value> {
            nntp_create_socket_impl(_interp, self_val.0, timeout.0)
        }

        fn getwelcome(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let dbg = _interp.get_attr(self_val.0, "debugging")?;
            let welcome = _interp.get_attr(self_val.0, "welcome")?;
            if _interp.truthy_value(&dbg)? {
                print_debug(_interp, "*welcome*", &welcome)?;
            }
            Ok(welcome)
        }

        fn getcapabilities(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let caps = _interp.get_attr(self_val.0, "_caps")?;
            if caps.is_none() {
                _interp.assign_attr(self_val.0.clone(), "nntp_version", Value::int(1))?;
                _interp.assign_attr(
                    self_val.0.clone(),
                    "nntp_implementation",
                    Value::none(),
                )?;
                let saved = save_error_frames();
                match call_method(_interp, self_val.0, "capabilities", &[]) {
                    Ok(pair) => {
                        let cap_dict = py_getitem(_interp, &pair, Value::int(1))?;
                        _interp.assign_attr(self_val.0.clone(), "_caps", cap_dict.clone())?;
                        let has_ver = _interp.eval_binary(
                            Value::string("VERSION"),
                            BinaryOp::In,
                            cap_dict.clone(),
                        )?;
                        if _interp.truthy_value(&has_ver)? {
                            let ver_list =
                                py_getitem(_interp, &cap_dict, Value::string("VERSION"))?;
                            let items = _interp.collect_iterable(&ver_list)?;
                            let mut max_ver: Option<i64> = None;
                            for item in items {
                                let iv = call_pos(
                                    _interp,
                                    Value::builtin_function("int"),
                                    &[item],
                                )?;
                                if let Some(n) = iv.as_int() {
                                    max_ver = Some(max_ver.map_or(n, |cur| cur.max(n)));
                                }
                            }
                            if let Some(mv) = max_ver {
                                _interp.assign_attr(
                                    self_val.0.clone(),
                                    "nntp_version",
                                    Value::int(mv),
                                )?;
                            }
                        }
                        let has_impl = _interp.eval_binary(
                            Value::string("IMPLEMENTATION"),
                            BinaryOp::In,
                            cap_dict.clone(),
                        )?;
                        if _interp.truthy_value(&has_impl)? {
                            let impl_list = py_getitem(
                                _interp,
                                &cap_dict,
                                Value::string("IMPLEMENTATION"),
                            )?;
                            let joined = call_method(
                                _interp,
                                &Value::string(" "),
                                "join",
                                &[impl_list],
                            )?;
                            _interp.assign_attr(
                                self_val.0.clone(),
                                "nntp_implementation",
                                joined,
                            )?;
                        }
                    }
                    Err(err)
                        if err_matches_nntp_class(_interp, &err, "NNTPPermanentError").is_some()
                            || err_matches_nntp_class(_interp, &err, "NNTPTemporaryError")
                                .is_some() =>
                    {
                        restore_error_frames(saved);
                        _interp.assign_attr(
                            self_val.0.clone(),
                            "_caps",
                            Value::dict(PyDict::default()),
                        )?;
                    }
                    Err(err) => return Err(err),
                }
            }
            _interp.get_attr(self_val.0, "_caps")
        }

        fn set_debuglevel(
            #[positional_only] self_val: PyValueRef<'_>,
            level: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "debugging", level.0)?;
            Ok(Value::none())
        }

        fn _putline(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyBytesLike<'_>,
        ) -> Result<Value> {
            let raw = line.as_bytes();
            let orig = Value::bytes(raw.to_vec());
            audit_event(
                _interp,
                "nntplib.putline",
                &[self_val.0.clone(), orig],
            )?;
            let mut full = Vec::with_capacity(raw.len() + 2);
            full.extend_from_slice(raw);
            full.extend_from_slice(CRLF_BYTES);
            let full_val = Value::bytes(full);
            let dbg = _interp.get_attr(self_val.0, "debugging")?.as_int().unwrap_or(0);
            if dbg > 1 {
                print_debug(_interp, "*put*", &full_val)?;
            }
            let file = _interp.get_attr(self_val.0, "file")?;
            call_method(_interp, &file, "write", &[full_val])?;
            call_method(_interp, &file, "flush", &[])?;
            Ok(Value::none())
        }

        fn _putcmd(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyStr<'_>,
        ) -> Result<Value> {
            let line_val = Value::string(&*line.0);
            let dbg = _interp.get_attr(self_val.0, "debugging")?;
            if _interp.truthy_value(&dbg)? {
                print_debug(_interp, "*cmd*", &line_val)?;
            }
            let encoding = _interp.get_attr(self_val.0, "encoding")?;
            let errors = _interp.get_attr(self_val.0, "errors")?;
            let encoded = call_method(_interp, &line_val, "encode", &[encoding, errors])?;
            call_method(_interp, self_val.0, "_putline", &[encoded])?;
            Ok(Value::none())
        }

        fn _getline(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] strip_crlf: OptValueRef<'_>,
        ) -> Result<Value> {
            let strip = match strip_crlf.as_value() {
                Some(v) => _interp.truthy_value(v)?,
                None => true,
            };
            let maxline = get_module_attr(_interp, "_MAXLINE")
                .ok()
                .and_then(|v| v.as_int())
                .unwrap_or(MAXLINE_VAL);
            let file = _interp.get_attr(self_val.0, "file")?;
            let line = call_method(_interp, &file, "readline", &[Value::int(maxline + 1)])?;
            let mut raw = value_to_bytes_vec(_interp, &line)?;
            if raw.len() as i64 > maxline {
                return Err(raise_nntp_error(_interp, "NNTPDataError", "line too long"));
            }
            let dbg = _interp.get_attr(self_val.0, "debugging")?.as_int().unwrap_or(0);
            if dbg > 1 {
                print_debug(_interp, "*get*", &line)?;
            }
            if raw.is_empty() {
                return Err(PyError::named("EOFError", ""));
            }
            if strip {
                if raw.ends_with(CRLF_BYTES) {
                    raw.truncate(raw.len() - 2);
                } else if raw.ends_with(b"\r") || raw.ends_with(b"\n") {
                    raw.truncate(raw.len() - 1);
                }
            }
            Ok(Value::bytes(raw))
        }

        fn _getresp(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let raw_resp = call_method(_interp, self_val.0, "_getline", &[])?;
            let dbg = _interp.get_attr(self_val.0, "debugging")?;
            if _interp.truthy_value(&dbg)? {
                print_debug(_interp, "*resp*", &raw_resp)?;
            }
            let encoding = _interp.get_attr(self_val.0, "encoding")?;
            let errors = _interp.get_attr(self_val.0, "errors")?;
            let resp = call_method(_interp, &raw_resp, "decode", &[encoding, errors])?;
            let resp_str = resp.as_str().unwrap_or_default();
            let first = resp_str.chars().next();
            match first {
                Some('4') => {
                    return Err(raise_nntp_error(
                        _interp,
                        "NNTPTemporaryError",
                        resp_str,
                    ));
                }
                Some('5') => {
                    return Err(raise_nntp_error(
                        _interp,
                        "NNTPPermanentError",
                        resp_str,
                    ));
                }
                Some('1' | '2' | '3') => Ok(resp),
                _ => Err(raise_nntp_error(
                    _interp,
                    "NNTPProtocolError",
                    resp_str,
                )),
            }
        }

        fn _getlongresp(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] file: OptValueRef<'_>,
        ) -> Result<Value> {
            let mut file_val = file.as_value().cloned().unwrap_or_else(Value::none);
            let mut opened_file: Option<Value> = None;

            let work_res: Result<Value> = (|| {
                if matches!(file_val.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)) {
                    let f = call_pos(
                        _interp,
                        Value::builtin_function("open"),
                        &[file_val.clone(), Value::string("wb")],
                    )?;
                    opened_file = Some(f.clone());
                    file_val = f;
                }

                let resp = call_method(_interp, self_val.0, "_getresp", &[])?;
                let resp_str = resp.as_str().unwrap_or_default();
                let code3: String = resp_str.chars().take(3).collect();
                let longresp = get_module_attr(_interp, "_LONGRESP")?;
                let in_long = _interp.eval_binary(
                    Value::string(&code3),
                    BinaryOp::In,
                    longresp,
                )?;
                if !_interp.truthy_value(&in_long)? {
                    return Err(raise_nntp_error(_interp, "NNTPReplyError", resp_str));
                }

                let mut lines = Vec::new();
                if !file_val.is_none() {
                    loop {
                        let line = call_method(
                            _interp,
                            self_val.0,
                            "_getline",
                            &[Value::bool_(false)],
                        )?;
                        let raw = value_to_bytes_vec(_interp, &line)?;
                        if raw == b".\r\n" || raw == b".\n" {
                            break;
                        }
                        let to_write = if raw.starts_with(b"..") {
                            Value::bytes(raw[1..].to_vec())
                        } else {
                            line
                        };
                        call_method(_interp, &file_val, "write", &[to_write])?;
                    }
                } else {
                    loop {
                        let line = call_method(_interp, self_val.0, "_getline", &[])?;
                        let raw = value_to_bytes_vec(_interp, &line)?;
                        if raw == b"." {
                            break;
                        }
                        if raw.starts_with(b"..") {
                            lines.push(Value::bytes(raw[1..].to_vec()));
                        } else {
                            lines.push(line);
                        }
                    }
                }
                Ok(Value::tuple(vec![resp, Value::list(lines)]))
            })();

            if let Some(f) = opened_file {
                let _ = swallow(|| call_method(_interp, &f, "close", &[]));
            }
            work_res
        }

        fn _shortcmd(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyValue,
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "_putcmd", &[line.0])?;
            call_method(_interp, self_val.0, "_getresp", &[])
        }

        fn _longcmd(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyValue,
            #[default(OptionalArg::Omitted)] file: OptValueRef<'_>,
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "_putcmd", &[line.0])?;
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            call_method(_interp, self_val.0, "_getlongresp", &[f])
        }

        fn _longcmdstring(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyValue,
            #[default(OptionalArg::Omitted)] file: OptValueRef<'_>,
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "_putcmd", &[line.0])?;
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            let pair = call_method(_interp, self_val.0, "_getlongresp", &[f])?;
            let resp = py_getitem(_interp, &pair, Value::int(0))?;
            let raw_list = py_getitem(_interp, &pair, Value::int(1))?;
            let items = _interp.collect_iterable(&raw_list)?;
            let encoding = _interp.get_attr(self_val.0, "encoding")?;
            let errors = _interp.get_attr(self_val.0, "errors")?;
            let mut decoded = Vec::with_capacity(items.len());
            for item in items {
                decoded.push(call_method(
                    _interp,
                    &item,
                    "decode",
                    &[encoding.clone(), errors.clone()],
                )?);
            }
            Ok(Value::tuple(vec![resp, Value::list(decoded)]))
        }

        fn _getoverviewfmt(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            if let Some(cached) = getattr_opt(_interp, self_val.0, "_cachedoverviewfmt")? {
                return Ok(cached);
            }
            let saved = save_error_frames();
            let fmt = match call_method(
                _interp,
                self_val.0,
                "_longcmdstring",
                &[Value::string("LIST OVERVIEW.FMT")],
            ) {
                Ok(pair) => {
                    let lines = py_getitem(_interp, &pair, Value::int(1))?;
                    parse_overview_fmt_impl(_interp, lines)?
                }
                Err(err)
                    if err_matches_nntp_class(_interp, &err, "NNTPPermanentError").is_some() =>
                {
                    restore_error_frames(saved);
                    Value::list(
                        DEFAULT_OVERVIEW_FMT
                            .iter()
                            .map(|s| Value::string(*s))
                            .collect(),
                    )
                }
                Err(err) => return Err(err),
            };
            _interp.assign_attr(self_val.0.clone(), "_cachedoverviewfmt", fmt.clone())?;
            Ok(fmt)
        }

        fn _grouplist(
            #[positional_only] _self: PyValueRef<'_>,
            lines: PyValue,
        ) -> Result<Value> {
            let group_info_cls = get_module_attr(_interp, "GroupInfo")?;
            let items = _interp.collect_iterable(&lines.0)?;
            let mut out = Vec::with_capacity(items.len());
            for line in items {
                let parts_val = call_method(_interp, &line, "split", &[])?;
                let parts = _interp.collect_iterable(&parts_val)?;
                let gi = call_pos(_interp, group_info_cls.clone(), &parts)?;
                out.push(gi);
            }
            Ok(Value::list(out))
        }

        fn capabilities(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let pair = call_method(
                _interp,
                self_val.0,
                "_longcmdstring",
                &[Value::string("CAPABILITIES")],
            )?;
            let resp = py_getitem(_interp, &pair, Value::int(0))?;
            let lines_val = py_getitem(_interp, &pair, Value::int(1))?;
            let lines = _interp.collect_iterable(&lines_val)?;
            let mut caps = PyDict::default();
            for line_val in lines {
                let line = value_to_str(_interp, &line_val)?;
                let mut parts = line.split_whitespace();
                if let Some(name) = parts.next() {
                    let tokens: Vec<Value> = parts.map(Value::string).collect();
                    caps.insert(PyKey::str_from(name), Value::list(tokens));
                }
            }
            Ok(Value::tuple(vec![resp, Value::dict(caps)]))
        }

        fn newgroups(
            #[positional_only] self_val: PyValueRef<'_>,
            date: PyValue,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            check_date_arg(_interp, &date.0)?;
            let ver = _interp.get_attr(self_val.0, "nntp_version")?.as_int().unwrap_or(1);
            let dt_pair = unparse_datetime_impl(_interp, &date.0, ver < 2)?;
            let d0 = py_getitem(_interp, &dt_pair, Value::int(0))?;
            let d1 = py_getitem(_interp, &dt_pair, Value::int(1))?;
            let date_str = value_to_str(_interp, &d0)?;
            let time_str = value_to_str(_interp, &d1)?;
            let cmd = format!("NEWGROUPS {date_str} {time_str}");
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            let pair = call_method(
                _interp,
                self_val.0,
                "_longcmdstring",
                &[Value::string(cmd), f],
            )?;
            let resp = py_getitem(_interp, &pair, Value::int(0))?;
            let lines = py_getitem(_interp, &pair, Value::int(1))?;
            let groups = call_method(_interp, self_val.0, "_grouplist", &[lines])?;
            Ok(Value::tuple(vec![resp, groups]))
        }

        fn newnews(
            #[positional_only] self_val: PyValueRef<'_>,
            group: PyStr<'_>,
            date: PyValue,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            check_date_arg(_interp, &date.0)?;
            let ver = _interp.get_attr(self_val.0, "nntp_version")?.as_int().unwrap_or(1);
            let dt_pair = unparse_datetime_impl(_interp, &date.0, ver < 2)?;
            let d0 = py_getitem(_interp, &dt_pair, Value::int(0))?;
            let d1 = py_getitem(_interp, &dt_pair, Value::int(1))?;
            let date_str = value_to_str(_interp, &d0)?;
            let time_str = value_to_str(_interp, &d1)?;
            let cmd = format!("NEWNEWS {} {date_str} {time_str}", group.0);
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            call_method(
                _interp,
                self_val.0,
                "_longcmdstring",
                &[Value::string(cmd), f],
            )
        }

        fn list(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] group_pattern: OptValueRef<'_>,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            let cmd = match group_pattern.as_value() {
                Some(v) if !v.is_none() => format!("LIST ACTIVE {}", value_to_str(_interp, v)?),
                _ => "LIST".to_string(),
            };
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            let pair = call_method(
                _interp,
                self_val.0,
                "_longcmdstring",
                &[Value::string(cmd), f],
            )?;
            let resp = py_getitem(_interp, &pair, Value::int(0))?;
            let lines = py_getitem(_interp, &pair, Value::int(1))?;
            let groups = call_method(_interp, self_val.0, "_grouplist", &[lines])?;
            Ok(Value::tuple(vec![resp, groups]))
        }

        fn _getdescriptions(
            #[positional_only] self_val: PyValueRef<'_>,
            group_pattern: PyStr<'_>,
            return_all: PyValue,
        ) -> Result<Value> {
            let all = _interp.truthy_value(&return_all.0)?;
            nntp_getdescriptions_impl(_interp, self_val.0, &group_pattern.0, all)
        }

        fn description(
            #[positional_only] self_val: PyValueRef<'_>,
            group: PyStr<'_>,
        ) -> Result<Value> {
            call_method(
                _interp,
                self_val.0,
                "_getdescriptions",
                &[Value::string(&*group.0), Value::bool_(false)],
            )
        }

        fn descriptions(
            #[positional_only] self_val: PyValueRef<'_>,
            group_pattern: PyStr<'_>,
        ) -> Result<Value> {
            call_method(
                _interp,
                self_val.0,
                "_getdescriptions",
                &[Value::string(&*group_pattern.0), Value::bool_(true)],
            )
        }

        fn group(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyStr<'_>,
        ) -> Result<Value> {
            let cmd = format!("GROUP {}", name.0);
            let resp = call_method(_interp, self_val.0, "_shortcmd", &[Value::string(cmd)])?;
            let resp_str = resp.as_str().unwrap_or_default();
            if !resp_str.starts_with("211") {
                return Err(raise_nntp_error(_interp, "NNTPReplyError", resp_str));
            }
            let words: Vec<&str> = resp_str.split_whitespace().collect();
            let count = if words.len() > 1 {
                parse_py_int(_interp, words[1])?
            } else {
                0
            };
            let first = if words.len() > 2 {
                parse_py_int(_interp, words[2])?
            } else {
                0
            };
            let last = if words.len() > 3 {
                parse_py_int(_interp, words[3])?
            } else {
                0
            };
            let group_name = if words.len() > 4 {
                words[4].to_lowercase()
            } else {
                name.0.to_string()
            };
            Ok(Value::tuple(vec![
                resp,
                Value::int(count),
                Value::int(first),
                Value::int(last),
                Value::string(group_name),
            ]))
        }

        fn help(
            #[positional_only] self_val: PyValueRef<'_>,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            call_method(
                _interp,
                self_val.0,
                "_longcmdstring",
                &[Value::string("HELP"), f],
            )
        }

        fn _statparse(
            #[positional_only] _self: PyValueRef<'_>,
            resp: PyStr<'_>,
        ) -> Result<Value> {
            let resp_str = &*resp.0;
            if !resp_str.starts_with("22") {
                return Err(raise_nntp_error(_interp, "NNTPReplyError", resp_str));
            }
            let words: Vec<&str> = resp_str.split_whitespace().collect();
            if words.len() < 3 {
                return Err(PyError::named("IndexError", "list index out of range"));
            }
            let art_num = parse_py_int(_interp, words[1])?;
            let message_id = words[2].to_string();
            Ok(Value::tuple(vec![
                Value::string(resp_str),
                Value::int(art_num),
                Value::string(message_id),
            ]))
        }

        fn _statcmd(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyValue,
        ) -> Result<Value> {
            let resp = call_method(_interp, self_val.0, "_shortcmd", &[line.0])?;
            call_method(_interp, self_val.0, "_statparse", &[resp])
        }

        fn stat(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] message_spec: OptValueRef<'_>,
        ) -> Result<Value> {
            let cmd = match message_spec.as_value() {
                Some(v) if _interp.truthy_value(v)? => {
                    format!("STAT {}", value_to_str(_interp, v)?)
                }
                _ => "STAT".to_string(),
            };
            call_method(_interp, self_val.0, "_statcmd", &[Value::string(cmd)])
        }

        fn next(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "_statcmd", &[Value::string("NEXT")])
        }

        fn last(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "_statcmd", &[Value::string("LAST")])
        }

        fn _artcmd(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyValue,
            #[default(OptionalArg::Omitted)] file: OptValueRef<'_>,
        ) -> Result<Value> {
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            let pair = call_method(_interp, self_val.0, "_longcmd", &[line.0, f])?;
            let resp = py_getitem(_interp, &pair, Value::int(0))?;
            let lines = py_getitem(_interp, &pair, Value::int(1))?;
            let stat_tup = call_method(_interp, self_val.0, "_statparse", &[resp])?;
            let resp2 = py_getitem(_interp, &stat_tup, Value::int(0))?;
            let art_num = py_getitem(_interp, &stat_tup, Value::int(1))?;
            let msg_id = py_getitem(_interp, &stat_tup, Value::int(2))?;
            let art_info_cls = get_module_attr(_interp, "ArticleInfo")?;
            let info = call_pos(_interp, art_info_cls, &[art_num, msg_id, lines])?;
            Ok(Value::tuple(vec![resp2, info]))
        }

        fn head(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] message_spec: OptValueRef<'_>,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            let cmd = match message_spec.as_value() {
                Some(v) if !v.is_none() => format!("HEAD {}", value_to_str(_interp, v)?),
                _ => "HEAD".to_string(),
            };
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            call_method(_interp, self_val.0, "_artcmd", &[Value::string(cmd), f])
        }

        fn body(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] message_spec: OptValueRef<'_>,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            let cmd = match message_spec.as_value() {
                Some(v) if !v.is_none() => format!("BODY {}", value_to_str(_interp, v)?),
                _ => "BODY".to_string(),
            };
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            call_method(_interp, self_val.0, "_artcmd", &[Value::string(cmd), f])
        }

        fn article(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] message_spec: OptValueRef<'_>,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            let cmd = match message_spec.as_value() {
                Some(v) if !v.is_none() => format!("ARTICLE {}", value_to_str(_interp, v)?),
                _ => "ARTICLE".to_string(),
            };
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            call_method(_interp, self_val.0, "_artcmd", &[Value::string(cmd), f])
        }

        fn slave(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "_shortcmd", &[Value::string("SLAVE")])
        }

        fn xhdr(
            #[positional_only] self_val: PyValueRef<'_>,
            hdr: PyStr<'_>,
            str: PyValue,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            nntp_xhdr_impl(_interp, self_val.0, &hdr.0, str.0, f)
        }

        fn xover(
            #[positional_only] self_val: PyValueRef<'_>,
            start: PyValue,
            end: PyValue,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            let s = value_to_str(_interp, &start.0)?;
            let e = value_to_str(_interp, &end.0)?;
            let cmd = format!("XOVER {s}-{e}");
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            let pair = call_method(
                _interp,
                self_val.0,
                "_longcmdstring",
                &[Value::string(cmd), f],
            )?;
            let resp = py_getitem(_interp, &pair, Value::int(0))?;
            let lines = py_getitem(_interp, &pair, Value::int(1))?;
            let fmt = call_method(_interp, self_val.0, "_getoverviewfmt", &[])?;
            let overview = parse_overview_impl(_interp, lines, fmt)?;
            Ok(Value::tuple(vec![resp, overview]))
        }

        fn over(
            #[positional_only] self_val: PyValueRef<'_>,
            message_spec: PyValue,
            #[keyword_only]
            #[default(OptionalArg::Omitted)]
            file: OptValueRef<'_>,
        ) -> Result<Value> {
            let caps = _interp.get_attr(self_val.0, "_caps")?;
            let has_over = _interp.eval_binary(Value::string("OVER"), BinaryOp::In, caps)?;
            let mut cmd = if _interp.truthy_value(&has_over)? {
                "OVER".to_string()
            } else {
                "XOVER".to_string()
            };
            if matches!(message_spec.0.kind(), ValueKind::Tuple(_) | ValueKind::List(_)) {
                let items = _interp.collect_iterable(&message_spec.0)?;
                if items.len() != 2 {
                    return Err(PyError::named(
                        "ValueError",
                        "message_spec sequence must have 2 elements",
                    ));
                }
                let start_s = value_to_str(_interp, &items[0])?;
                let end_s = if _interp.truthy_value(&items[1])? {
                    value_to_str(_interp, &items[1])?
                } else {
                    String::new()
                };
                cmd.push_str(&format!(" {start_s}-{end_s}"));
            } else if !message_spec.0.is_none() {
                let space_spec = _interp.eval_binary(
                    Value::string(format!("{cmd} ")),
                    BinaryOp::Add,
                    message_spec.0,
                )?;
                cmd = value_to_str(_interp, &space_spec)?;
            }
            let f = file.as_value().cloned().unwrap_or_else(Value::none);
            let pair = call_method(
                _interp,
                self_val.0,
                "_longcmdstring",
                &[Value::string(cmd), f],
            )?;
            let resp = py_getitem(_interp, &pair, Value::int(0))?;
            let lines = py_getitem(_interp, &pair, Value::int(1))?;
            let fmt = call_method(_interp, self_val.0, "_getoverviewfmt", &[])?;
            let overview = parse_overview_impl(_interp, lines, fmt)?;
            Ok(Value::tuple(vec![resp, overview]))
        }

        fn date(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let resp = call_method(_interp, self_val.0, "_shortcmd", &[Value::string("DATE")])?;
            let resp_str = resp.as_str().unwrap_or_default();
            if !resp_str.starts_with("111") {
                return Err(raise_nntp_error(_interp, "NNTPReplyError", resp_str));
            }
            let elem: Vec<&str> = resp_str.split_whitespace().collect();
            if elem.len() != 2 || elem[1].len() != 14 {
                return Err(raise_nntp_error(_interp, "NNTPDataError", resp_str));
            }
            let dt = parse_datetime_impl(_interp, elem[1], None)?;
            Ok(Value::tuple(vec![resp, dt]))
        }

        fn _post(
            #[positional_only] self_val: PyValueRef<'_>,
            command: PyStr<'_>,
            f: PyValue,
        ) -> Result<Value> {
            nntp_post_impl(_interp, self_val.0, &command.0, f.0)
        }

        fn post(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "_post", &[Value::string("POST"), data.0])
        }

        fn ihave(
            #[positional_only] self_val: PyValueRef<'_>,
            message_id: PyValue,
            data: PyValue,
        ) -> Result<Value> {
            let mid = value_to_str(_interp, &message_id.0)?;
            call_method(
                _interp,
                self_val.0,
                "_post",
                &[Value::string(format!("IHAVE {mid}")), data.0],
            )
        }

        fn _close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let close_file_res: Result<()> = (|| {
                let file = _interp.get_attr(self_val.0, "file")?;
                if _interp.truthy_value(&file)? {
                    call_method(_interp, &file, "close", &[])?;
                    del_attr(_interp, self_val.0, "file")?;
                }
                Ok(())
            })();
            let sock = _interp.get_attr(self_val.0, "sock")?;
            let close_sock_res = call_method(_interp, &sock, "close", &[]);
            close_file_res?;
            close_sock_res?;
            Ok(Value::none())
        }

        fn quit(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let resp_res =
                call_method(_interp, self_val.0, "_shortcmd", &[Value::string("QUIT")]);
            let close_res = call_method(_interp, self_val.0, "_close", &[]);
            let resp = resp_res?;
            close_res?;
            Ok(resp)
        }

        fn login(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] user: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] password: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] usenetrc: OptValueRef<'_>,
        ) -> Result<Value> {
            let authed = _interp.get_attr(self_val.0, "authenticated")?;
            if _interp.truthy_value(&authed)? {
                return Err(PyError::named("ValueError", "Already logged in."));
            }
            let mut user_val = user.as_value().cloned().unwrap_or_else(Value::none);
            let mut pass_val = password.as_value().cloned().unwrap_or_else(Value::none);
            let use_netrc = match usenetrc.as_value() {
                Some(v) => _interp.truthy_value(v)?,
                None => true,
            };
            if !_interp.truthy_value(&user_val)? && !use_netrc {
                return Err(PyError::named(
                    "ValueError",
                    "At least one of `user` and `usenetrc` must be specified",
                ));
            }
            if use_netrc && !_interp.truthy_value(&user_val)? {
                let saved = save_error_frames();
                let netrc_res: Result<()> = (|| {
                    let netrc_mod = _interp.load_module("netrc")?;
                    let netrc_cls = _interp.get_attr(&netrc_mod, "netrc")?;
                    let creds = call_pos(_interp, netrc_cls, &[])?;
                    let host = _interp.get_attr(self_val.0, "host")?;
                    let auth = call_method(_interp, &creds, "authenticators", &[host])?;
                    if _interp.truthy_value(&auth)? {
                        user_val = py_getitem(_interp, &auth, Value::int(0))?;
                        pass_val = py_getitem(_interp, &auth, Value::int(2))?;
                    }
                    Ok(())
                })();
                if let Err(err) = netrc_res {
                    if is_exception(_interp, &err, "OSError") {
                        restore_error_frames(saved);
                    } else {
                        return Err(err);
                    }
                }
            }
            if !_interp.truthy_value(&user_val)? {
                return Ok(Value::none());
            }
            let user_str = value_to_str(_interp, &user_val)?;
            let resp = call_method(
                _interp,
                self_val.0,
                "_shortcmd",
                &[Value::string(format!("authinfo user {user_str}"))],
            )?;
            let resp_str = resp.as_str().unwrap_or_default();
            if resp_str.starts_with("381") {
                if !_interp.truthy_value(&pass_val)? {
                    return Err(raise_nntp_error(_interp, "NNTPReplyError", resp_str));
                }
                let pass_str = value_to_str(_interp, &pass_val)?;
                let pass_resp = call_method(
                    _interp,
                    self_val.0,
                    "_shortcmd",
                    &[Value::string(format!("authinfo pass {pass_str}"))],
                )?;
                let pass_resp_str = pass_resp.as_str().unwrap_or_default();
                if !pass_resp_str.starts_with("281") {
                    return Err(raise_nntp_error(
                        _interp,
                        "NNTPPermanentError",
                        pass_resp_str,
                    ));
                }
            }
            _interp.assign_attr(self_val.0.clone(), "_caps", Value::none())?;
            call_method(_interp, self_val.0, "getcapabilities", &[])?;
            let after_auth = _interp.get_attr(self_val.0, "readermode_afterauth")?;
            if _interp.truthy_value(&after_auth)? {
                let caps = _interp.get_attr(self_val.0, "_caps")?;
                let has_reader = _interp.eval_binary(
                    Value::string("READER"),
                    BinaryOp::In,
                    caps,
                )?;
                if !_interp.truthy_value(&has_reader)? {
                    call_method(_interp, self_val.0, "_setreadermode", &[])?;
                    _interp.assign_attr(self_val.0.clone(), "_caps", Value::none())?;
                    call_method(_interp, self_val.0, "getcapabilities", &[])?;
                }
            }
            Ok(Value::none())
        }

        fn _setreadermode(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let saved = save_error_frames();
            match call_method(
                _interp,
                self_val.0,
                "_shortcmd",
                &[Value::string("mode reader")],
            ) {
                Ok(welcome) => {
                    _interp.assign_attr(self_val.0.clone(), "welcome", welcome)?;
                }
                Err(err)
                    if err_matches_nntp_class(_interp, &err, "NNTPPermanentError").is_some() =>
                {
                    restore_error_frames(saved);
                }
                Err(err) => {
                    if let Some(exc) = err_matches_nntp_class(_interp, &err, "NNTPTemporaryError") {
                        let resp_val = _interp.get_attr(&exc, "response")?;
                        if resp_val.as_str().is_some_and(|s| s.starts_with("480")) {
                            restore_error_frames(saved);
                            _interp.assign_attr(
                                self_val.0.clone(),
                                "readermode_afterauth",
                                Value::bool_(true),
                            )?;
                            return Ok(Value::none());
                        }
                    }
                    return Err(err);
                }
            }
            Ok(Value::none())
        }

        fn starttls(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] context: OptValueRef<'_>,
        ) -> Result<Value> {
            let tls_on = _interp.get_attr(self_val.0, "tls_on")?;
            if _interp.truthy_value(&tls_on)? {
                return Err(PyError::named("ValueError", "TLS is already enabled."));
            }
            let authed = _interp.get_attr(self_val.0, "authenticated")?;
            if _interp.truthy_value(&authed)? {
                return Err(PyError::named(
                    "ValueError",
                    "TLS cannot be started after authentication.",
                ));
            }
            let resp = call_method(
                _interp,
                self_val.0,
                "_shortcmd",
                &[Value::string("STARTTLS")],
            )?;
            if resp.as_str().unwrap_or_default().starts_with("382") {
                let file = _interp.get_attr(self_val.0, "file")?;
                call_method(_interp, &file, "close", &[])?;
                let sock = _interp.get_attr(self_val.0, "sock")?;
                let host = _interp.get_attr(self_val.0, "host")?;
                let ctx = context.as_value().cloned().unwrap_or_else(Value::none);
                let wrapped = encrypt_on_impl(_interp, sock, ctx, host)?;
                let new_file = call_method(_interp, &wrapped, "makefile", &[Value::string("rwb")])?;
                _interp.assign_attr(self_val.0.clone(), "sock", wrapped)?;
                _interp.assign_attr(self_val.0.clone(), "file", new_file)?;
                _interp.assign_attr(self_val.0.clone(), "tls_on", Value::bool_(true))?;
                _interp.assign_attr(self_val.0.clone(), "_caps", Value::none())?;
                call_method(_interp, self_val.0, "getcapabilities", &[])?;
                Ok(Value::none())
            } else {
                Err(raise_nntp_error(
                    _interp,
                    "NNTPError",
                    "TLS failed to start.",
                ))
            }
        }
    }

    // ── NNTP_SSL ─────────────────────────────────────────────────────────────

    class NNTP_SSL("NNTP") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            host: PyValue,
            #[default(OptionalArg::Omitted)] port: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] user: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] password: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] ssl_context: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] readermode: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] usenetrc: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let ssl_ctx_val = ssl_context.as_value().cloned().unwrap_or_else(Value::none);
            _interp.assign_attr(self_val.0.clone(), "ssl_context", ssl_ctx_val)?;
            let port_val = match port.as_value() {
                Some(v) => v.clone(),
                None => Value::int(NNTP_SSL_PORT_VAL),
            };
            let user_val = user.as_value().cloned().unwrap_or_else(Value::none);
            let password_val = password.as_value().cloned().unwrap_or_else(Value::none);
            let readermode_val = readermode.as_value().cloned().unwrap_or_else(Value::none);
            let usenetrc_val = usenetrc
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::bool_(false));
            let timeout_val = match timeout.as_value() {
                Some(v) => v.clone(),
                None => global_default_timeout(_interp)?,
            };
            nntp_init_impl(
                _interp,
                self_val.0,
                host.0,
                port_val,
                user_val,
                password_val,
                readermode_val,
                usenetrc_val,
                timeout_val,
            )?;
            Ok(Value::none())
        }

        fn _create_socket(
            #[positional_only] self_val: PyValueRef<'_>,
            timeout: PyValue,
        ) -> Result<Value> {
            let sock = nntp_create_socket_impl(_interp, self_val.0, timeout.0)?;
            let ssl_ctx = _interp.get_attr(self_val.0, "ssl_context")?;
            let host = _interp.get_attr(self_val.0, "host")?;
            match encrypt_on_impl(_interp, sock.clone(), ssl_ctx, host) {
                Ok(wrapped) => Ok(wrapped),
                Err(err) => {
                    let _ = swallow(|| call_method(_interp, &sock, "close", &[]));
                    Err(err)
                }
            }
        }
    }
}
