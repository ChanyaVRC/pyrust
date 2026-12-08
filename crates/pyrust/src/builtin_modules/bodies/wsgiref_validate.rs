// `wsgiref.validate` module — 100% native-Rust Python 3.12 PEP 3333 WSGI
// compliance validator using PyRust's expanded macro toolkit (`pyrust_module!`,
// `exception`, `class`, `#[native_state]`, `#[varargs]`, `#[varkwargs]`).
//
// Provides `validator`, `WSGIWarning`, `assert_`, `check_string_type`,
// `check_environ`, `check_input`, `check_errors`, `check_status`,
// `check_headers`, `check_content_type`, `check_exc_info`, `check_iterator`,
// `header_re`, `bad_header_value_re`, `InputWrapper`, `ErrorWrapper`,
// `WriteWrapper`, `IteratorWrapper`, and `PartialIteratorWrapper`.
//
// Reference: <https://docs.python.org/3/library/wsgiref.html#module-wsgiref.validate>

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr, value_type_name_str};
use crate::value::{PyKey, PyModule, Value, ValueKind};

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    if let Ok(re_mod) = interp.load_module("re")
        && let Ok(compile_fn) = interp.get_attr(&re_mod, "compile")
    {
        if let Ok(header_re) = call_pos(
            interp,
            compile_fn.clone(),
            &[Value::string(r"^[a-zA-Z][a-zA-Z0-9\-_]*$")],
        ) {
            module
                .borrow_mut()
                .insert_attr("header_re".to_string(), header_re);
        }
        if let Ok(bad_val_re) = call_pos(interp, compile_fn, &[Value::string(r"[\000-\037]")]) {
            module
                .borrow_mut()
                .insert_attr("bad_header_value_re".to_string(), bad_val_re);
        }
    }
    Ok(())
}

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

fn val_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("wsgiref.validate")?;
    interp.get_attr(&m, name)
}

fn warn_wsgi(interp: &mut Interpreter, msg: String) -> Result<()> {
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let wsgi_warning = val_attr(interp, "WSGIWarning")?;
    call_pos(interp, warn_fn, &[Value::string(msg), wsgi_warning])?;
    Ok(())
}

fn assert_cond(cond: bool, msg: impl Into<String>) -> Result<()> {
    if !cond {
        return Err(PyError::named("AssertionError", msg.into()));
    }
    Ok(())
}

fn check_string_type_impl(interp: &mut Interpreter, val: &Value, title: &str) -> Result<String> {
    match val.kind() {
        ValueKind::Str(s) => Ok(s.to_string()),
        _ => {
            let repr = render_value_repr(interp, val)?;
            Err(PyError::named(
                "AssertionError",
                format!("{title} must be of type str (got {repr})"),
            ))
        }
    }
}

fn check_bytes_type(val: &Value, title: &str) -> Result<()> {
    assert_cond(
        matches!(val.kind(), ValueKind::Bytes(_)),
        format!(
            "{title} must be of type bytes (got {})",
            value_type_name_str(val)
        ),
    )
}

fn is_valid_header_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn find_bad_header_value_char(val: &str) -> Option<char> {
    val.chars().find(|&c| (c as u32) <= 0o37)
}

fn check_status_impl(interp: &mut Interpreter, status: &Value) -> Result<()> {
    let s = check_string_type_impl(interp, status, "Status")?;
    let status_code = s
        .split_whitespace()
        .next()
        .ok_or_else(|| PyError::named("IndexError", "list index out of range".to_string()))?;
    assert_cond(
        status_code.len() == 3,
        format!(
            "Status codes must be three characters: {}",
            render_value_repr(interp, &Value::string(status_code))?
        ),
    )?;
    let int_val = call_pos(
        interp,
        Value::builtin_function("int"),
        &[Value::string(status_code)],
    )?;
    let status_int = int_val.as_int().unwrap_or(0);
    assert_cond(
        status_int >= 100,
        format!("Status code is invalid: {status_int}"),
    )?;
    if s.len() < 4 || s.as_bytes()[3] != b' ' {
        let s_repr = render_value_repr(interp, &Value::string(&s))?;
        warn_wsgi(
            interp,
            format!(
                "The status string ({s_repr}) should be a three-digit integer followed by a single space and a status explanation"
            ),
        )?;
    }
    Ok(())
}

fn check_headers_impl(interp: &mut Interpreter, headers: &Value) -> Result<()> {
    if !matches!(headers.kind(), ValueKind::List(_)) {
        let h_repr = render_value_repr(interp, headers)?;
        return Err(PyError::named(
            "AssertionError",
            format!(
                "Headers ({h_repr}) must be of type list: <class '{}'>",
                value_type_name_str(headers)
            ),
        ));
    }
    let items = interp.collect_iterable(headers)?;
    for item in items {
        if !matches!(item.kind(), ValueKind::Tuple(_)) {
            let item_repr = render_value_repr(interp, &item)?;
            return Err(PyError::named(
                "AssertionError",
                format!(
                    "Individual headers ({item_repr}) must be of type tuple: <class '{}'>",
                    value_type_name_str(&item)
                ),
            ));
        }
        let pair = interp.collect_iterable(&item)?;
        assert_cond(pair.len() == 2, "")?;
        let name = check_string_type_impl(interp, &pair[0], "Header name")?;
        let val = check_string_type_impl(interp, &pair[1], "Header value")?;
        if name.eq_ignore_ascii_case("status") {
            let v_repr = render_value_repr(interp, &pair[1])?;
            return Err(PyError::named(
                "AssertionError",
                format!(
                    "The Status header cannot be used; it conflicts with CGI script, and HTTP status is not given through headers (value: {v_repr})."
                ),
            ));
        }
        if name.contains('\n') || name.contains(':') {
            let n_repr = render_value_repr(interp, &pair[0])?;
            return Err(PyError::named(
                "AssertionError",
                format!("Header names may not contain ':' or '\\n': {n_repr}"),
            ));
        }
        if !is_valid_header_name(&name) {
            let n_repr = render_value_repr(interp, &pair[0])?;
            return Err(PyError::named(
                "AssertionError",
                format!("Bad header name: {n_repr}"),
            ));
        }
        if name.ends_with('-') || name.ends_with('_') {
            let n_repr = render_value_repr(interp, &pair[0])?;
            return Err(PyError::named(
                "AssertionError",
                format!("Names may not end in '-' or '_': {n_repr}"),
            ));
        }
        if let Some(bad_ch) = find_bad_header_value_char(&val) {
            let v_repr = render_value_repr(interp, &pair[1])?;
            let c_repr = render_value_repr(interp, &Value::string(bad_ch.to_string()))?;
            return Err(PyError::named(
                "AssertionError",
                format!("Bad header value: {v_repr} (bad char: {c_repr})"),
            ));
        }
    }
    Ok(())
}

fn check_content_type_impl(
    interp: &mut Interpreter,
    status: &Value,
    headers: &Value,
) -> Result<()> {
    let s = check_string_type_impl(interp, status, "Status")?;
    let status_code = s
        .split_whitespace()
        .next()
        .ok_or_else(|| PyError::named("IndexError", "list index out of range".to_string()))?;
    let code = call_pos(
        interp,
        Value::builtin_function("int"),
        &[Value::string(status_code)],
    )?
    .as_int()
    .unwrap_or(0);
    let no_message_body = code == 204 || code == 304;
    let items = interp.collect_iterable(headers)?;
    for item in items {
        let pair = interp.collect_iterable(&item)?;
        if pair.len() != 2 {
            return Err(PyError::named(
                "ValueError",
                format!(
                    "not enough values to unpack (expected 2, got {})",
                    pair.len()
                ),
            ));
        }
        let name = check_string_type_impl(interp, &pair[0], "Header name")?;
        if name.eq_ignore_ascii_case("content-type") {
            if !no_message_body {
                return Ok(());
            }
            return Err(PyError::named(
                "AssertionError",
                format!(
                    "Content-Type header found in a {code} response, which must not return content."
                ),
            ));
        }
    }
    if !no_message_body {
        let h_str = interp.render_value_as_str(headers)?;
        return Err(PyError::named(
            "AssertionError",
            format!("No Content-Type header found in headers ({h_str})"),
        ));
    }
    Ok(())
}

fn check_exc_info_impl(interp: &mut Interpreter, exc_info: &Value) -> Result<()> {
    if exc_info.is_none() || matches!(exc_info.kind(), ValueKind::Tuple(_)) {
        return Ok(());
    }
    let ei_repr = render_value_repr(interp, exc_info)?;
    Err(PyError::named(
        "AssertionError",
        format!(
            "exc_info ({ei_repr}) is not a tuple: <class '{}'>",
            value_type_name_str(exc_info)
        ),
    ))
}

fn check_input_impl(interp: &mut Interpreter, wsgi_input: &Value) -> Result<()> {
    for attr in ["read", "readline", "readlines", "__iter__"] {
        if interp.get_attr(wsgi_input, attr).is_err() {
            let repr = render_value_repr(interp, wsgi_input)?;
            return Err(PyError::named(
                "AssertionError",
                format!("wsgi.input ({repr}) doesn't have the attribute {attr}"),
            ));
        }
    }
    Ok(())
}

fn check_errors_impl(interp: &mut Interpreter, wsgi_errors: &Value) -> Result<()> {
    for attr in ["flush", "write", "writelines"] {
        if interp.get_attr(wsgi_errors, attr).is_err() {
            let repr = render_value_repr(interp, wsgi_errors)?;
            return Err(PyError::named(
                "AssertionError",
                format!("wsgi.errors ({repr}) doesn't have the attribute {attr}"),
            ));
        }
    }
    Ok(())
}

fn check_iterator_impl(interp: &mut Interpreter, iterator: &Value) -> Result<()> {
    let builtins = interp.load_module("builtins")?;
    let str_cls = interp.get_attr(&builtins, "str")?;
    let bytes_cls = interp.get_attr(&builtins, "bytes")?;
    let is_str_or_bytes = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[iterator.clone(), Value::tuple(vec![str_cls, bytes_cls])],
    )?;
    assert_cond(
        !interp.truthy_value(&is_str_or_bytes)?,
        "You should not return a string as your application iterator, instead return a single-item list containing a bytestring.",
    )
}

fn check_environ_impl(interp: &mut Interpreter, environ: &Value) -> Result<()> {
    if !matches!(environ.kind(), ValueKind::Dict(_)) {
        let env_repr = render_value_repr(interp, environ)?;
        return Err(PyError::named(
            "AssertionError",
            format!(
                "Environment is not of the right type: <class '{}'> (environment: {env_repr})",
                value_type_name_str(environ)
            ),
        ));
    }
    let dict = environ.as_dict().unwrap();
    for key in [
        "REQUEST_METHOD",
        "SERVER_NAME",
        "SERVER_PORT",
        "wsgi.version",
        "wsgi.input",
        "wsgi.errors",
        "wsgi.multithread",
        "wsgi.multiprocess",
        "wsgi.run_once",
    ] {
        assert_cond(
            dict.get(&PyKey::str_from(key)).is_some(),
            format!("Environment missing required key: '{key}'"),
        )?;
    }
    for key in ["HTTP_CONTENT_TYPE", "HTTP_CONTENT_LENGTH"] {
        assert_cond(
            dict.get(&PyKey::str_from(key)).is_none(),
            format!(
                "Environment should not have the key: {key} (use {} instead)",
                &key[5..]
            ),
        )?;
    }
    let missing_qs = dict.get(&PyKey::str_from("QUERY_STRING")).is_none();
    let entries: Vec<(String, Value)> = {
        let mut out = Vec::with_capacity(dict.len());
        for (k, v) in dict.iter() {
            let PyKey::Str(sv) = k else {
                return Err(PyError::named(
                    "AssertionError",
                    "Environment contains non-string key",
                ));
            };
            out.push((sv.as_str().unwrap_or_default().to_string(), v.clone()));
        }
        out
    };
    let ver = dict.get(&PyKey::str_from("wsgi.version")).cloned().unwrap();
    let scheme_opt = dict.get(&PyKey::str_from("wsgi.url_scheme")).cloned();
    let wsgi_input = dict.get(&PyKey::str_from("wsgi.input")).cloned().unwrap();
    let wsgi_errors = dict.get(&PyKey::str_from("wsgi.errors")).cloned().unwrap();
    let req_method = dict
        .get(&PyKey::str_from("REQUEST_METHOD"))
        .cloned()
        .unwrap();
    let script_name = dict.get(&PyKey::str_from("SCRIPT_NAME")).cloned();
    let path_info = dict.get(&PyKey::str_from("PATH_INFO")).cloned();
    let content_length = dict.get(&PyKey::str_from("CONTENT_LENGTH")).cloned();
    let has_path_info = path_info.is_some();
    drop(dict);

    if missing_qs {
        warn_wsgi(
            interp,
            "QUERY_STRING is not in the WSGI environment; the cgi module will use sys.argv when this variable is missing, so application errors are more likely".to_string(),
        )?;
    }

    for (ks, v) in &entries {
        if ks.contains('.') {
            continue;
        }
        if !matches!(v.kind(), ValueKind::Str(_)) {
            let v_repr = render_value_repr(interp, v)?;
            return Err(PyError::named(
                "AssertionError",
                format!(
                    "Environmental variable {ks} is not a string: <class '{}'> (value: {v_repr})",
                    value_type_name_str(v)
                ),
            ));
        }
    }

    if !matches!(ver.kind(), ValueKind::Tuple(_)) {
        let ver_repr = render_value_repr(interp, &ver)?;
        return Err(PyError::named(
            "AssertionError",
            format!("wsgi.version should be a tuple ({ver_repr})"),
        ));
    }

    let scheme_val =
        scheme_opt.ok_or_else(|| PyError::named("KeyError", "'wsgi.url_scheme'".to_string()))?;
    let scheme_ok = matches!(scheme_val.as_str(), Some("http" | "https"));
    if !scheme_ok {
        let s_repr = render_value_repr(interp, &scheme_val)?;
        return Err(PyError::named(
            "AssertionError",
            format!("wsgi.url_scheme unknown: {s_repr}"),
        ));
    }

    check_input_impl(interp, &wsgi_input)?;
    check_errors_impl(interp, &wsgi_errors)?;

    let rm_str = req_method.as_str().unwrap_or("");
    if !matches!(
        rm_str,
        "GET" | "HEAD" | "POST" | "OPTIONS" | "PATCH" | "PUT" | "DELETE" | "TRACE"
    ) {
        let rm_repr = render_value_repr(interp, &req_method)?;
        warn_wsgi(interp, format!("Unknown REQUEST_METHOD: {rm_repr}"))?;
    }

    if let Some(ref sn) = script_name
        && interp.truthy_value(sn)?
        && !sn.as_str().is_some_and(|s| s.starts_with('/'))
    {
        let sn_repr = render_value_repr(interp, sn)?;
        return Err(PyError::named(
            "AssertionError",
            format!("SCRIPT_NAME doesn't start with /: {sn_repr}"),
        ));
    }
    if let Some(ref pi) = path_info
        && interp.truthy_value(pi)?
        && !pi.as_str().is_some_and(|s| s.starts_with('/'))
    {
        let pi_repr = render_value_repr(interp, pi)?;
        return Err(PyError::named(
            "AssertionError",
            format!("PATH_INFO doesn't start with /: {pi_repr}"),
        ));
    }
    if let Some(ref cl) = content_length
        && interp.truthy_value(cl)?
    {
        let cl_int = call_pos(
            interp,
            Value::builtin_function("int"),
            std::slice::from_ref(cl),
        )?;
        let nonneg = cl_int.as_int().is_some_and(|n| n >= 0);
        if !nonneg {
            let cl_repr = render_value_repr(interp, cl)?;
            return Err(PyError::named(
                "AssertionError",
                format!("Invalid CONTENT_LENGTH: {cl_repr}"),
            ));
        }
    }
    let sn_truthy = match script_name {
        Some(ref sn) => interp.truthy_value(sn)?,
        None => false,
    };
    if !sn_truthy {
        assert_cond(
            has_path_info,
            "One of SCRIPT_NAME or PATH_INFO are required (PATH_INFO should at least be '/' if SCRIPT_NAME is empty)",
        )?;
    }
    if script_name.as_ref().and_then(Value::as_str) == Some("/") {
        return Err(PyError::named(
            "AssertionError",
            "SCRIPT_NAME cannot be '/'; it should instead be '', and PATH_INFO should be '/'",
        ));
    }
    Ok(())
}

struct ValidatorAppState {
    application: Value,
}

struct StartResponseState {
    orig_start_response: Value,
    start_response_started: Value, // list holding bools/statuses so IteratorWrapper sees it
}

struct WriteWrapperState {
    writer: Value,
}

struct IteratorWrapperState {
    original_iterator: Value,
    iterator: Value,
    closed: bool,
    check_start_response: Value,
}

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![Value::string("validator")]),
    }

    exception WSGIWarning(Warning);

    fn assert_(cond: PyValue, #[varargs] args: &[Value]) -> Result<Value> {
        if !_interp.truthy_value(&cond.0)? {
            let exc_cls = crate::interpreter::lookup_exc_class("AssertionError")
                .map(Value::py_class)
                .unwrap_or_else(|| Value::builtin_function("AssertionError"));
            let exc = call_pos(_interp, exc_cls, args)?;
            return Err(PyError::raised(exc));
        }
        Ok(Value::none())
    }

    fn check_string_type(value: PyValue, title: PyValue) -> Result<Value> {
        let title_str = _interp.render_value_as_str(&title.0)?;
        check_string_type_impl(_interp, &value.0, &title_str)?;
        Ok(value.0)
    }

    fn check_environ(environ: PyValue) -> Result<Value> {
        check_environ_impl(_interp, &environ.0)?;
        Ok(Value::none())
    }

    fn check_input(wsgi_input: PyValue) -> Result<Value> {
        check_input_impl(_interp, &wsgi_input.0)?;
        Ok(Value::none())
    }

    fn check_errors(wsgi_errors: PyValue) -> Result<Value> {
        check_errors_impl(_interp, &wsgi_errors.0)?;
        Ok(Value::none())
    }

    fn check_status(status: PyValue) -> Result<Value> {
        check_status_impl(_interp, &status.0)?;
        Ok(Value::none())
    }

    fn check_headers(headers: PyValue) -> Result<Value> {
        check_headers_impl(_interp, &headers.0)?;
        Ok(Value::none())
    }

    fn check_content_type(status: PyValue, headers: PyValue) -> Result<Value> {
        check_content_type_impl(_interp, &status.0, &headers.0)?;
        Ok(Value::none())
    }

    fn check_exc_info(exc_info: PyValue) -> Result<Value> {
        check_exc_info_impl(_interp, &exc_info.0)?;
        Ok(Value::none())
    }

    fn check_iterator(iterator: PyValue) -> Result<Value> {
        check_iterator_impl(_interp, &iterator.0)?;
        Ok(Value::none())
    }

    class InputWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            wsgi_input: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "input", wsgi_input.0)?;
            Ok(Value::none())
        }

        fn read(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            assert_cond(args.len() <= 1, "input.read() takes at most 1 argument")?;
            let inp = _interp.get_attr(self_val.0, "input")?;
            let v = call_method(_interp, &inp, "read", args)?;
            check_bytes_type(&v, "input.read() return value")?;
            Ok(v)
        }

        fn readline(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            assert_cond(args.len() <= 1, "input.readline() takes at most 1 argument")?;
            let inp = _interp.get_attr(self_val.0, "input")?;
            let v = call_method(_interp, &inp, "readline", args)?;
            check_bytes_type(&v, "input.readline() return value")?;
            Ok(v)
        }

        fn readlines(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            assert_cond(args.len() <= 1, "input.readlines() takes at most 1 argument")?;
            let inp = _interp.get_attr(self_val.0, "input")?;
            let lines = call_method(_interp, &inp, "readlines", args)?;
            assert_cond(
                matches!(lines.kind(), ValueKind::List(_)),
                "input.readlines() must return a list",
            )?;
            for line in _interp.collect_iterable(&lines)? {
                check_bytes_type(&line, "input.readlines() line")?;
            }
            Ok(lines)
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __next__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let line = call_method(_interp, self_val.0, "readline", &[])?;
            if !_interp.truthy_value(&line)? {
                return Err(PyError::named("StopIteration", ""));
            }
            Ok(line)
        }

        fn close(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Err(PyError::named(
                "AssertionError",
                "input.close() must not be called",
            ))
        }
    }

    class ErrorWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            wsgi_errors: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "errors", wsgi_errors.0)?;
            Ok(Value::none())
        }

        fn write(#[positional_only] self_val: PyValueRef<'_>, s: PyValue) -> Result<Value> {
            check_string_type_impl(_interp, &s.0, "errors.write() argument")?;
            let errs = _interp.get_attr(self_val.0, "errors")?;
            call_method(_interp, &errs, "write", &[s.0])?;
            Ok(Value::none())
        }

        fn flush(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let errs = _interp.get_attr(self_val.0, "errors")?;
            call_method(_interp, &errs, "flush", &[])?;
            Ok(Value::none())
        }

        fn writelines(
            #[positional_only] self_val: PyValueRef<'_>,
            seq: PyValue,
        ) -> Result<Value> {
            for line in _interp.collect_iterable(&seq.0)? {
                call_method(_interp, self_val.0, "write", &[line])?;
            }
            Ok(Value::none())
        }

        fn close(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Err(PyError::named(
                "AssertionError",
                "errors.close() must not be called",
            ))
        }
    }

    #[native_state(WriteWrapperState)]
    class WriteWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            wsgi_writer: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                WriteWrapperState {
                    writer: wsgi_writer.0.clone(),
                },
            )?;
            _interp.assign_attr(self_val.0.clone(), "writer", wsgi_writer.0)?;
            Ok(Value::none())
        }

        fn __call__(#[positional_only] self_val: PyValueRef<'_>, s: PyValue) -> Result<Value> {
            check_bytes_type(&s.0, "write() argument")?;
            let writer = with_state(self_val.0, |st| Ok(st.writer.clone()))?;
            call_pos(_interp, writer, &[s.0])
        }
    }

    #[native_state(StartResponseState)]
    class _StartResponseWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            orig: PyValue,
            started: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                StartResponseState {
                    orig_start_response: orig.0,
                    start_response_started: started.0,
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kw: IndexMap<String, Value>,
        ) -> Result<Value> {
            assert_cond(
                kw.is_empty(),
                "start_response() does not accept keyword arguments",
            )?;
            assert_cond(
                args.len() == 2 || args.len() == 3,
                format!("Two or three arguments expected; got {} arguments", args.len()),
            )?;
            let status = &args[0];
            let headers = &args[1];
            let exc_info = args.get(2).cloned().unwrap_or_else(Value::none);

            let (orig, started) = with_state(self_val.0, |st| {
                Ok((
                    st.orig_start_response.clone(),
                    st.start_response_started.clone(),
                ))
            })?;
            check_status_impl(_interp, status)?;
            check_headers_impl(_interp, headers)?;
            check_content_type_impl(_interp, status, headers)?;
            check_exc_info_impl(_interp, &exc_info)?;
            call_method(_interp, &started, "append", &[Value::none()])?;

            let writer = call_pos(_interp, orig, args)?;
            let ww_cls = val_attr(_interp, "WriteWrapper")?;
            call_pos(_interp, ww_cls, &[writer])
        }
    }

    #[native_state(IteratorWrapperState)]
    class IteratorWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            wsgi_iterator: PyValue,
            check_start_response: PyValue,
        ) -> Result<Value> {
            let iter_obj = call_pos(
                _interp,
                Value::builtin_function("iter"),
                std::slice::from_ref(&wsgi_iterator.0),
            )?;
            set_state(
                self_val.0,
                IteratorWrapperState {
                    original_iterator: wsgi_iterator.0.clone(),
                    iterator: iter_obj,
                    closed: false,
                    check_start_response: check_start_response.0,
                },
            )?;
            _interp.assign_attr(self_val.0.clone(), "original_iterator", wsgi_iterator.0)?;
            Ok(Value::none())
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __next__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (closed, iter_obj, started) = with_state(self_val.0, |st| {
                Ok((
                    st.closed,
                    st.iterator.clone(),
                    st.check_start_response.clone(),
                ))
            })?;
            assert_cond(!closed, "Iterator read after closed")?;
            let v = call_pos(_interp, Value::builtin_function("next"), &[iter_obj])?;
            check_bytes_type(&v, "Iterator yielded non-bytes")?;
            if !_interp.truthy_value(&started)? {
                return Err(PyError::named(
                    "AssertionError",
                    "The application returns and we started iterating over its body, but start_response has not yet been called",
                ));
            }
            Ok(v)
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let orig = with_state_mut(self_val.0, |st| {
                st.closed = true;
                Ok(st.original_iterator.clone())
            })?;
            if let Ok(close_fn) = _interp.get_attr(&orig, "close") {
                call_pos(_interp, close_fn, &[])?;
            }
            Ok(Value::none())
        }
    }

    class PartialIteratorWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            wsgi_iterator: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "iterator", wsgi_iterator.0)?;
            Ok(Value::none())
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let it = _interp.get_attr(self_val.0, "iterator")?;
            let iw = val_attr(_interp, "IteratorWrapper")?;
            call_pos(_interp, iw, &[it, Value::list(vec![Value::bool_(true)])])
        }
    }

    #[native_state(ValidatorAppState)]
    class _LintApp {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            application: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                ValidatorAppState {
                    application: application.0,
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kw: IndexMap<String, Value>,
        ) -> Result<Value> {
            assert_cond(kw.is_empty(), "WSGI application takes no keyword arguments")?;
            assert_cond(
                args.len() == 2,
                format!("Two arguments required; got {}", args.len()),
            )?;
            let environ = &args[0];
            let start_response = &args[1];
            check_environ_impl(_interp, environ)?;

            // Wrap wsgi.input and wsgi.errors in validating wrappers.
            let inp = environ
                .as_dict()
                .and_then(|d| d.get(&PyKey::str_from("wsgi.input")).cloned())
                .unwrap();
            let err = environ
                .as_dict()
                .and_then(|d| d.get(&PyKey::str_from("wsgi.errors")).cloned())
                .unwrap();
            let iw_cls = val_attr(_interp, "InputWrapper")?;
            let ew_cls = val_attr(_interp, "ErrorWrapper")?;
            let wrapped_inp = call_pos(_interp, iw_cls, &[inp])?;
            let wrapped_err = call_pos(_interp, ew_cls, &[err])?;
            environ.dict_insert(PyKey::str_from("wsgi.input"), wrapped_inp)?;
            environ.dict_insert(PyKey::str_from("wsgi.errors"), wrapped_err)?;

            let started = Value::list(Vec::new());
            let sr_cls = val_attr(_interp, "_StartResponseWrapper")?;
            let wrapped_sr = call_pos(_interp, sr_cls, &[start_response.clone(), started.clone()])?;

            let app = with_state(self_val.0, |st| Ok(st.application.clone()))?;
            let iterator = call_pos(_interp, app, &[environ.clone(), wrapped_sr])?;
            assert_cond(
                !iterator.is_none() && !matches!(iterator.kind(), ValueKind::Bool(false)),
                "The application must return an iterator, if only an empty list",
            )?;
            check_iterator_impl(_interp, &iterator)?;
            let iter_cls = val_attr(_interp, "IteratorWrapper")?;
            call_pos(_interp, iter_cls, &[iterator, started])
        }
    }

    fn validator(application: PyValue) -> Result<Value> {
        let lint_cls = val_attr(_interp, "_LintApp")?;
        call_pos(_interp, lint_cls, &[application.0])
    }
}
