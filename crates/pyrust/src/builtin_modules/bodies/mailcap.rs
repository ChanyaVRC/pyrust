// `mailcap` — 100% native-Rust port of CPython 3.12.3's `Lib/mailcap.py`
// (PEP 594 legacy module, issue #3996).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyIndex, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, render_value_repr};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

const MODULE_DOC: &str = "Mailcap file handling.  See RFC 1524.";

const DEPRECATION_MSG_TEMPLATE: &str = "The {name} module is deprecated and will be removed in \
Python {remove}. See the mimetypes module for an alternative.";

const DEPRECATION_MSG_RENDERED: &str = "The mailcap module is deprecated and will be removed in \
Python 3.13. See the mimetypes module for an alternative.";

const UNSAFE_PATTERN: &str = r"[^\xa1-\U0010FFFF\w@+=:,./-]";

fn all_list() -> Value {
    Value::list(vec![Value::string("getcaps"), Value::string("findmatch")])
}

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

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
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    method: &str,
    args: &[Value],
) -> Result<Value> {
    let f = interp.get_attr(obj, method)?;
    call_pos(interp, f, args)
}

fn get_self_mod(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("mailcap")
}

fn emit_warning(
    interp: &mut Interpreter,
    message: &str,
    category: Value,
    stacklevel: i64,
) -> Result<()> {
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    call_kw(
        interp,
        warn_fn,
        &[Value::string(message), category],
        &[("stacklevel", Value::int(stacklevel))],
    )?;
    Ok(())
}

fn unsafe_warning_class(interp: &mut Interpreter) -> Result<Value> {
    let self_mod = get_self_mod(interp)?;
    interp.get_attr(&self_mod, "UnsafeMailcapInput")
}

fn is_unsafe_input(interp: &mut Interpreter, text: &str) -> Result<bool> {
    let self_mod = get_self_mod(interp)?;
    let find_unsafe = interp.get_attr(&self_mod, "_find_unsafe")?;
    let m = call_pos(interp, find_unsafe, &[Value::string(text)])?;
    interp.truthy_value(&m)
}

fn py_contains(interp: &mut Interpreter, container: &Value, key: &Value) -> Result<bool> {
    if let ValueKind::Dict(d) = container.kind()
        && let Some(s) = key.as_str()
    {
        return Ok(d.contains_key(&PyKey::str_from(s)));
    }
    let contains = interp.get_attr(container, "__contains__")?;
    let res = call_pos(interp, contains, std::slice::from_ref(key))?;
    interp.truthy_value(&res)
}

fn py_getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    let getitem = interp.get_attr(obj, "__getitem__")?;
    call_pos(interp, getitem, std::slice::from_ref(key))
}

fn py_setitem(interp: &mut Interpreter, obj: &Value, key: &Value, val: Value) -> Result<()> {
    let setitem = interp.get_attr(obj, "__setitem__")?;
    call_pos(interp, setitem, &[key.clone(), val])?;
    Ok(())
}

fn parsefield_chars(chars: &[char], mut i: usize, n: usize) -> (String, usize) {
    let start = i;
    while i < n {
        let c = chars[i];
        if c == ';' {
            break;
        } else if c == '\\' {
            i += 2;
        } else {
            i += 1;
        }
    }
    let end = i.min(chars.len());
    let slice_start = start.min(end);
    let raw: String = chars[slice_start..end].iter().collect();
    (raw.trim().to_string(), i)
}

fn parseline_impl(line: &str) -> (Option<String>, Option<PyDict>) {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    let mut fields: Vec<String> = Vec::new();
    while i < n {
        let (field, next_i) = parsefield_chars(&chars, i, n);
        fields.push(field);
        i = next_i + 1;
    }
    if fields.len() < 2 {
        return (None, None);
    }
    let key = fields[0].clone();
    let view = fields[1].clone();
    let mut dict = PyDict::default();
    dict.insert(PyKey::str_from("view"), Value::string(view));
    for field in &fields[2..] {
        let (fkey, fvalue) = match field.find('=') {
            None => (field.clone(), String::new()),
            Some(eq) => (
                field[..eq].trim().to_string(),
                field[eq + 1..].trim().to_string(),
            ),
        };
        let py_key = PyKey::str_from(&fkey);
        if !dict.contains_key(&py_key) {
            dict.insert(py_key, Value::string(fvalue));
        }
    }
    (Some(key), Some(dict))
}

fn findparam_impl(interp: &mut Interpreter, name: &str, plist: &Value) -> Result<String> {
    let needle = format!("{}=", name.to_lowercase());
    let needle_chars: Vec<char> = needle.chars().collect();
    let n = needle_chars.len();
    let items = interp.collect_iterable(plist)?;
    for p_val in items {
        let p = p_val.as_str().ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!(
                    "expected str in plist, got {}",
                    pyrust_core::error_type_name(&p_val)
                ),
            )
        })?;
        let p_chars: Vec<char> = p.chars().collect();
        if p_chars.len() >= n {
            let prefix: String = p_chars[..n].iter().collect();
            if prefix.to_lowercase() == needle {
                return Ok(p_chars[n..].iter().collect());
            }
        }
    }
    Ok(String::new())
}

fn subst_impl(
    interp: &mut Interpreter,
    field: &str,
    mime_type: &str,
    filename: &Value,
    plist: &Value,
) -> Result<Value> {
    let chars: Vec<char> = field.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    let mut res = String::new();
    while i < n {
        let c = chars[i];
        i += 1;
        if c != '%' {
            if c == '\\' {
                if i < n {
                    res.push(chars[i]);
                }
                i += 1;
            } else {
                res.push(c);
            }
        } else {
            if i >= n {
                return Err(PyError::named("IndexError", "string index out of range"));
            }
            let c = chars[i];
            i += 1;
            match c {
                '%' => res.push('%'),
                's' => {
                    let fn_str = filename.as_str().ok_or_else(|| {
                        PyError::named(
                            "TypeError",
                            format!(
                                "can only concatenate str (not \"{}\") to str",
                                pyrust_core::error_type_name(filename)
                            ),
                        )
                    })?;
                    res.push_str(fn_str);
                }
                't' => {
                    if is_unsafe_input(interp, mime_type)? {
                        let r = render_value_repr(interp, &Value::string(mime_type))?;
                        let msg =
                            format!("Refusing to substitute MIME type {r} into a shell command.");
                        let cat = unsafe_warning_class(interp)?;
                        emit_warning(interp, &msg, cat, 1)?;
                        return Ok(Value::none());
                    }
                    res.push_str(mime_type);
                }
                '{' => {
                    let start = i;
                    while i < n && chars[i] != '}' {
                        i += 1;
                    }
                    let name: String = chars[start..i].iter().collect();
                    i += 1;
                    let param = findparam_impl(interp, &name, plist)?;
                    if is_unsafe_input(interp, &param)? {
                        let r = render_value_repr(interp, &Value::string(&param))?;
                        let msg = format!(
                            "Refusing to substitute parameter {r} ({name}) into a shell command"
                        );
                        let cat = unsafe_warning_class(interp)?;
                        emit_warning(interp, &msg, cat, 1)?;
                        return Ok(Value::none());
                    }
                    res.push_str(&param);
                }
                other => {
                    res.push('%');
                    res.push(other);
                }
            }
        }
    }
    Ok(Value::string(res))
}

fn readmailcapfile_impl(
    interp: &mut Interpreter,
    fp: &Value,
    mut lineno: Option<i64>,
) -> Result<Value> {
    let mut caps = PyDict::default();
    loop {
        let line_val = call_method(interp, fp, "readline", &[])?;
        let line_s = line_val.as_str().ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!(
                    "expected str from readline(), got {}",
                    pyrust_core::error_type_name(&line_val)
                ),
            )
        })?;
        if line_s.is_empty() {
            break;
        }
        let mut line = line_s.to_string();
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut nextline = line.clone();
        while nextline.ends_with("\\\n") {
            let nl_val = call_method(interp, fp, "readline", &[])?;
            let nl_s = nl_val.as_str().unwrap_or("");
            nextline = if nl_s.is_empty() {
                "\n".to_string()
            } else {
                nl_s.to_string()
            };
            line.truncate(line.len() - 2);
            line.push_str(&nextline);
        }
        let (key_opt, fields_opt) = parseline_impl(&line);
        let (Some(key), Some(mut fields)) = (key_opt, fields_opt) else {
            continue;
        };
        if key.is_empty() || fields.is_empty() {
            continue;
        }
        if let Some(ref mut ln) = lineno {
            fields.insert(PyKey::str_from("lineno"), Value::int(*ln));
            *ln += 1;
        }
        let norm_key = key
            .split('/')
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("/")
            .to_lowercase();
        let py_key = PyKey::str_from(&norm_key);
        let fields_val = Value::dict(fields);
        if let Some(existing) = caps.get(&py_key).cloned() {
            call_method(interp, &existing, "append", &[fields_val])?;
        } else {
            caps.insert(py_key, Value::list(vec![fields_val]));
        }
    }
    let lineno_val = match lineno {
        Some(n) => Value::int(n),
        None => Value::none(),
    };
    Ok(Value::tuple(vec![Value::dict(caps), lineno_val]))
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let os_mod = interp.load_module("os")?;
    let warnings_mod = interp.load_module("warnings")?;
    let re_mod = interp.load_module("re")?;

    let dep_cls = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    emit_warning(interp, DEPRECATION_MSG_RENDERED, dep_cls, 1)?;

    let compile_fn = interp.get_attr(&re_mod, "compile")?;
    let pattern = call_pos(interp, compile_fn, &[Value::string(UNSAFE_PATTERN)])?;
    let find_unsafe = interp.get_attr(&pattern, "search")?;

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("_find_unsafe".to_string(), find_unsafe);
    Ok(())
}

pyrust_module! {
    constants {
        "__all__" => all_list(),
        "_DEPRECATION_MSG" => Value::string(DEPRECATION_MSG_TEMPLATE),
    }

    /// Warning raised when refusing unsafe input
    exception UnsafeMailcapInput(Warning);

    fn lineno_sort_key(entry: PyValueRef<'_>) -> Result<Value> {
        let lineno_key = Value::string("lineno");
        if py_contains(_interp, entry.0, &lineno_key)? {
            let val = py_getitem(_interp, entry.0, &lineno_key)?;
            Ok(Value::tuple(vec![Value::int(0), val]))
        } else {
            Ok(Value::tuple(vec![Value::int(1), Value::int(0)]))
        }
    }

    /// Return a dictionary containing the mailcap database.
    fn getcaps() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let list_fn = _interp.get_attr(&self_mod, "listmailcapfiles")?;
        let files_val = call_pos(_interp, list_fn, &[])?;
        let files = _interp.collect_iterable(&files_val)?;

        let caps = Value::dict(PyDict::default());
        let mut lineno = Value::int(0);
        let read_fn = _interp.get_attr(&self_mod, "_readmailcapfile")?;

        for path in files {
            let fp = match call_pos(
                _interp,
                Value::builtin_function("open"),
                &[path, Value::string("r")],
            ) {
                Ok(f) => f,
                Err(e) if e.class_name_is("OSError") => continue,
                Err(e) => return Err(e),
            };

            let read_res = call_pos(_interp, read_fn.clone(), &[fp.clone(), lineno.clone()]);
            let _ = call_method(_interp, &fp, "close", &[]);
            let pair = read_res?;
            let items = _interp.collect_iterable(&pair)?;
            if items.len() != 2 {
                return Err(PyError::named("ValueError", "expected 2-tuple from _readmailcapfile"));
            }
            let morecaps = &items[0];
            lineno = items[1].clone();

            let more_items_val = call_method(_interp, morecaps, "items", &[])?;
            let more_items = _interp.collect_iterable(&more_items_val)?;
            for kv in more_items {
                let kv_vec = _interp.collect_iterable(&kv)?;
                if kv_vec.len() != 2 {
                    continue;
                }
                let k = &kv_vec[0];
                let v = &kv_vec[1];
                if py_contains(_interp, &caps, k)? {
                    let existing = py_getitem(_interp, &caps, k)?;
                    let mut combined = _interp.collect_iterable(&existing)?;
                    combined.extend(_interp.collect_iterable(v)?);
                    py_setitem(_interp, &caps, k, Value::list(combined))?;
                } else {
                    py_setitem(_interp, &caps, k, v.clone())?;
                }
            }
        }
        Ok(caps)
    }

    /// Return a list of all mailcap files found on the system.
    fn listmailcapfiles() -> Result<Value> {
        let os_mod = _interp.load_module("os")?;
        let environ = _interp.get_attr(&os_mod, "environ")?;
        let mailcaps_key = Value::string("MAILCAPS");
        if py_contains(_interp, &environ, &mailcaps_key)? {
            let pathstr = py_getitem(_interp, &environ, &mailcaps_key)?;
            let pathsep = _interp.get_attr(&os_mod, "pathsep")?;
            call_method(_interp, &pathstr, "split", &[pathsep])
        } else {
            let home_key = Value::string("HOME");
            let home = if py_contains(_interp, &environ, &home_key)? {
                let h = py_getitem(_interp, &environ, &home_key)?;
                h.as_str().unwrap_or(".").to_string()
            } else {
                ".".to_string()
            };
            Ok(Value::list(vec![
                Value::string(format!("{home}/.mailcap")),
                Value::string("/etc/mailcap"),
                Value::string("/usr/etc/mailcap"),
                Value::string("/usr/local/etc/mailcap"),
            ]))
        }
    }

    /// Read a mailcap file and return a dictionary keyed by MIME type.
    fn readmailcapfile(fp: PyValueRef<'_>) -> Result<Value> {
        let dep_cls = lookup_exc_class("DeprecationWarning")
            .map(Value::py_class)
            .unwrap_or_else(Value::none);
        emit_warning(
            _interp,
            "readmailcapfile is deprecated, use getcaps instead",
            dep_cls,
            1,
        )?;
        let pair = readmailcapfile_impl(_interp, fp.0, None)?;
        let items = _interp.collect_iterable(&pair)?;
        Ok(items.into_iter().next().unwrap_or_else(Value::none))
    }

    /// Internal helper reading a mailcap file with optional line number tracking.
    fn _readmailcapfile(fp: PyValueRef<'_>, lineno: PyValueRef<'_>) -> Result<Value> {
        let ln = if lineno.0.is_none() {
            None
        } else if let Some(n) = lineno.0.as_int() {
            Some(n)
        } else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "lineno must be int or None, got {}",
                    pyrust_core::error_type_name(lineno.0)
                ),
            ));
        };
        readmailcapfile_impl(_interp, fp.0, ln)
    }

    /// Parse one entry in a mailcap file and return a dictionary.
    fn parseline(line: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        match parseline_impl(&line.0) {
            (Some(k), Some(d)) => Ok(Value::tuple(vec![Value::string(k), Value::dict(d)])),
            _ => Ok(Value::tuple(vec![Value::none(), Value::none()])),
        }
    }

    /// Separate one key-value pair in a mailcap entry.
    fn parsefield(line: PyStr<'_>, i: PyIndex, n: PyIndex) -> Result<Value> {
        let _ = _interp;
        let chars: Vec<char> = line.0.chars().collect();
        let start = i.expect_i64("parsefield", "i")?.max(0) as usize;
        let limit = n.expect_i64("parsefield", "n")?.max(0) as usize;
        let (field, next_i) = parsefield_chars(&chars, start, limit);
        Ok(Value::tuple(vec![
            Value::string(field),
            Value::int(next_i as i64),
        ]))
    }

    /// Find a match for a mailcap entry.
    #[allow(non_snake_case)]
    fn findmatch(
        caps: PyValueRef<'_>,
        MIMEtype: PyStr<'_>,
        #[default(OptionalArg::Omitted)] key: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] filename: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] plist: OptValueRef<'_>,
    ) -> Result<Value> {
        let key_val = key
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::string("view"));
        let filename_val = filename
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::string("/dev/null"));
        let plist_val = plist
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::list(Vec::new()));

        let filename_str = filename_val.as_str().ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!(
                    "expected string or bytes-like object, got '{}'",
                    pyrust_core::error_type_name(&filename_val)
                ),
            )
        })?;
        if is_unsafe_input(_interp, filename_str)? {
            let r = render_value_repr(_interp, &filename_val)?;
            let msg = format!(
                "Refusing to use mailcap with filename {r}. Use a safe temporary filename."
            );
            let cat = unsafe_warning_class(_interp)?;
            emit_warning(_interp, &msg, cat, 1)?;
            return Ok(Value::tuple(vec![Value::none(), Value::none()]));
        }

        let mime_str: &str = &MIMEtype.0;
        let self_mod = get_self_mod(_interp)?;
        let lookup_fn = _interp.get_attr(&self_mod, "lookup")?;
        let entries_val = call_pos(
            _interp,
            lookup_fn,
            &[caps.0.clone(), Value::string(mime_str), key_val.clone()],
        )?;
        let entries = _interp.collect_iterable(&entries_val)?;
        let subst_fn = _interp.get_attr(&self_mod, "subst")?;
        let os_mod = _interp.load_module("os")?;
        let system_fn = _interp.get_attr(&os_mod, "system")?;
        let test_key = Value::string("test");

        for e in entries {
            if py_contains(_interp, &e, &test_key)? {
                let test_field = py_getitem(_interp, &e, &test_key)?;
                // Matches CPython 3.12.3 line 186: `subst(e['test'], filename, plist)`
                let test = call_pos(
                    _interp,
                    subst_fn.clone(),
                    &[test_field, filename_val.clone(), plist_val.clone()],
                )?;
                if test.is_none() {
                    continue;
                }
                if _interp.truthy_value(&test)? {
                    let rc = call_pos(_interp, system_fn.clone(), &[test])?;
                    let is_zero = _interp.values_richcompare_eq(&rc, &Value::int(0))?;
                    if !is_zero {
                        continue;
                    }
                }
            }
            let field_val = py_getitem(_interp, &e, &key_val)?;
            let command = call_pos(
                _interp,
                subst_fn.clone(),
                &[
                    field_val,
                    Value::string(mime_str),
                    filename_val.clone(),
                    plist_val.clone(),
                ],
            )?;
            if !command.is_none() {
                return Ok(Value::tuple(vec![command, e]));
            }
        }
        Ok(Value::tuple(vec![Value::none(), Value::none()]))
    }

    #[allow(non_snake_case)]
    fn lookup(
        caps: PyValueRef<'_>,
        MIMEtype: PyStr<'_>,
        #[default(OptionalArg::Omitted)] key: OptValueRef<'_>,
    ) -> Result<Value> {
        let mime_str: &str = &MIMEtype.0;
        let mut entries: Vec<Value> = Vec::new();
        let exact_key = Value::string(mime_str);
        if py_contains(_interp, caps.0, &exact_key)? {
            let exact = py_getitem(_interp, caps.0, &exact_key)?;
            entries.extend(_interp.collect_iterable(&exact)?);
        }
        let major = mime_str.split('/').next().unwrap_or("");
        let wildcard_key = Value::string(format!("{major}/*"));
        if py_contains(_interp, caps.0, &wildcard_key)? {
            let wild = py_getitem(_interp, caps.0, &wildcard_key)?;
            entries.extend(_interp.collect_iterable(&wild)?);
        }
        if let Some(k) = key.as_value()
            && !k.is_none()
        {
            let mut filtered = Vec::with_capacity(entries.len());
            for e in entries {
                if py_contains(_interp, &e, k)? {
                    filtered.push(e);
                }
            }
            entries = filtered;
        }
        let self_mod = get_self_mod(_interp)?;
        let sort_key_fn = _interp.get_attr(&self_mod, "lineno_sort_key")?;
        call_kw(
            _interp,
            Value::builtin_function("sorted"),
            &[Value::list(entries)],
            &[("key", sort_key_fn)],
        )
    }

    #[allow(non_snake_case)]
    fn subst(
        field: PyStr<'_>,
        MIMEtype: PyStr<'_>,
        filename: PyValue,
        #[default(OptionalArg::Omitted)] plist: OptValueRef<'_>,
    ) -> Result<Value> {
        let plist_val = plist
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::list(Vec::new()));
        subst_impl(_interp, &field.0, &MIMEtype.0, &filename.0, &plist_val)
    }

    fn findparam(name: PyStr<'_>, plist: PyValueRef<'_>) -> Result<Value> {
        let found = findparam_impl(_interp, &name.0, plist.0)?;
        Ok(Value::string(found))
    }

    fn show(caps: PyValueRef<'_>) -> Result<Value> {
        let print_fn = Value::builtin_function("print");
        let self_mod = get_self_mod(_interp)?;
        call_pos(_interp, print_fn.clone(), &[Value::string("Mailcap files:")])?;
        let list_fn = _interp.get_attr(&self_mod, "listmailcapfiles")?;
        let files_val = call_pos(_interp, list_fn, &[])?;
        for f in _interp.collect_iterable(&files_val)? {
            let s = f.as_str().unwrap_or("");
            call_pos(_interp, print_fn.clone(), &[Value::string(format!("\t{s}"))])?;
        }
        call_pos(_interp, print_fn.clone(), &[])?;
        let caps_val = if !_interp.truthy_value(caps.0)? {
            let getcaps_fn = _interp.get_attr(&self_mod, "getcaps")?;
            call_pos(_interp, getcaps_fn, &[])?
        } else {
            caps.0.clone()
        };
        call_pos(_interp, print_fn.clone(), &[Value::string("Mailcap entries:")])?;
        call_pos(_interp, print_fn.clone(), &[])?;
        let ckeys_val = call_pos(
            _interp,
            Value::builtin_function("sorted"),
            std::slice::from_ref(&caps_val),
        )?;
        for mtype in _interp.collect_iterable(&ckeys_val)? {
            call_pos(_interp, print_fn.clone(), std::slice::from_ref(&mtype))?;
            let entries = py_getitem(_interp, &caps_val, &mtype)?;
            for e in _interp.collect_iterable(&entries)? {
                let keys_val = call_pos(_interp, Value::builtin_function("sorted"), std::slice::from_ref(&e))?;
                for k in _interp.collect_iterable(&keys_val)? {
                    let ks = _interp.render_value_as_str(&k)?;
                    let val = py_getitem(_interp, &e, &k)?;
                    call_pos(
                        _interp,
                        print_fn.clone(),
                        &[Value::string(format!("  {ks:<15}")), val],
                    )?;
                }
                call_pos(_interp, print_fn.clone(), &[])?;
            }
        }
        Ok(Value::none())
    }

    fn test() -> Result<Value> {
        let sys_mod = _interp.load_module("sys")?;
        let argv_val = _interp.get_attr(&sys_mod, "argv")?;
        let argv = _interp.collect_iterable(&argv_val)?;
        let self_mod = get_self_mod(_interp)?;
        let getcaps_fn = _interp.get_attr(&self_mod, "getcaps")?;
        let caps = call_pos(_interp, getcaps_fn, &[])?;
        if argv.len() <= 1 {
            let show_fn = _interp.get_attr(&self_mod, "show")?;
            call_pos(_interp, show_fn, &[caps])?;
            return Ok(Value::none());
        }
        let print_fn = Value::builtin_function("print");
        let findmatch_fn = _interp.get_attr(&self_mod, "findmatch")?;
        let os_mod = _interp.load_module("os")?;
        let system_fn = _interp.get_attr(&os_mod, "system")?;
        let wait_fn = _interp.get_attr(&os_mod, "waitstatus_to_exitcode")?;
        let mut i = 1usize;
        while i < argv.len() {
            if i + 1 >= argv.len() {
                call_pos(
                    _interp,
                    print_fn,
                    &[Value::string("usage: mailcap [MIMEtype file] ...")],
                )?;
                return Ok(Value::none());
            }
            let mime = argv[i].clone();
            let file = argv[i + 1].clone();
            let res = call_pos(
                _interp,
                findmatch_fn.clone(),
                &[caps.clone(), mime, Value::string("view"), file],
            )?;
            let pair = _interp.collect_iterable(&res)?;
            let command = pair.first().cloned().unwrap_or_else(Value::none);
            if !_interp.truthy_value(&command)? {
                let type_cls = Value::builtin_function("type");
                call_pos(
                    _interp,
                    print_fn.clone(),
                    &[Value::string("No viewer found for"), type_cls],
                )?;
            } else {
                call_pos(
                    _interp,
                    print_fn.clone(),
                    &[Value::string("Executing:"), command.clone()],
                )?;
                let sts = call_pos(_interp, system_fn.clone(), &[command])?;
                let code = call_pos(_interp, wait_fn.clone(), &[sts])?;
                if _interp.truthy_value(&code)? {
                    call_pos(
                        _interp,
                        print_fn.clone(),
                        &[Value::string("Exit status:"), code],
                    )?;
                }
            }
            i += 2;
        }
        Ok(Value::none())
    }
}
