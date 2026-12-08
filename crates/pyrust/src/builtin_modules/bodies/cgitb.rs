// `cgitb` module — 100% native-Rust CPython 3.12.3 implementation (PEP 594, #3995).
//
// Emits CPython 3.12.3's `DeprecationWarning` on import:
//   "'cgitb' is deprecated and slated for removal in Python 3.13"
//
// Implements `reset`, `__UNDEF__`, `small`, `strong`, `grey`, `lookup`,
// `scanvars`, `html`, `text`, `Hook`, `handler`, and `enable`.
//
// Reference: <https://docs.python.org/3.12/library/cgitb.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyModule, Value, ValueKind};

const CGITB_DOC: &str = "More comprehensive traceback formatting for Python scripts.\n\n\
To enable this module, do:\n\n\
    import cgitb; cgitb.enable()\n\n\
at the top of your script.  The optional arguments to enable() are:\n\n\
    display     - if true, tracebacks are displayed in the web browser\n\
    logdir      - if set, tracebacks are written to files in this directory\n\
    context     - number of lines of source code to show for each stack frame\n\
    format      - 'text' or 'html' controls the output format\n\n\
By default, tracebacks are displayed but not saved, the context is 5 lines\n\
and the output format is 'html' (for backwards compatibility with the\n\
original use of this module)\n\n\
Alternatively, if you have caught an exception and want cgitb to display it\n\
for you, call cgitb.handler().  The optional argument to handler() is a\n\
3-item tuple (etype, evalue, etb) just like the value of sys.exc_info().\n\
The default handler displays output as HTML.\n\n";

const RESET_HTML: &str = "<!--: spam\n\
Content-Type: text/html\n\n\
<body bgcolor=\"#f0f0f8\"><font color=\"#f0f0f8\" size=\"-5\"> -->\n\
<body bgcolor=\"#f0f0f8\"><font color=\"#f0f0f8\" size=\"-5\"> --> -->\n\
</font> </font> </font> </script> </object> </blockquote> </pre>\n\
</table> </table> </table> </table> </table> </font> </font> </font>";

type ClassRc = Rc<RefCell<PyClass>>;

// Per-interpreter hidden helper classes for `reader` and `formatvalue`
// callbacks passed to `tokenize.generate_tokens` and `inspect.formatargvalues`
// without polluting `dir(cgitb)`.
pyrust_core::gil_local! {
    static LINE_READER_CLASSES: RefCell<Vec<ClassRc>> = const { RefCell::new(Vec::new()) };
    static FORMAT_VALUE_CLASSES: RefCell<Vec<ClassRc>> = const { RefCell::new(Vec::new()) };
}

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_RESET: Sig = sig("reset", &[], 0);
const SIG_SMALL: Sig = sig("small", &["text"], 0);
const SIG_STRONG: Sig = sig("strong", &["text"], 0);
const SIG_GREY: Sig = sig("grey", &["text"], 0);
const SIG_LOOKUP: Sig = sig("lookup", &["name", "frame", "locals"], 0);
const SIG_SCANVARS: Sig = sig("scanvars", &["reader", "frame", "locals"], 0);
const SIG_HTML: Sig = sig("html", &["einfo", "context"], 1);
const SIG_TEXT: Sig = sig("text", &["einfo", "context"], 1);
const SIG_ENABLE: Sig = sig("enable", &["display", "logdir", "context", "format"], 4);

const SIG_HOOK_INIT: Sig = sig(
    "Hook.__init__",
    &["self", "display", "logdir", "context", "file", "format"],
    5,
);
const SIG_HOOK_CALL: Sig = sig("Hook.__call__", &["self", "etype", "evalue", "etb"], 0);
const SIG_HOOK_HANDLE: Sig = sig("Hook.handle", &["self", "info"], 1);

const SIG_LINE_READER_CALL: Sig = sig("reader", &["self"], 0);
const SIG_FORMAT_VALUE_CALL: Sig = sig("<lambda>", &["self", "value"], 0);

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

fn cgitb_mod(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("cgitb")
}

fn cgitb_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = cgitb_mod(interp)?;
    interp.get_attr(&m, name)
}

fn dep(interp: &mut Interpreter, name: &str) -> Result<Value> {
    if let Ok(module) = interp.load_module("cgitb")
        && let Ok(val) = interp.get_attr(&module, name)
    {
        return Ok(val);
    }
    interp.load_module(name)
}

fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

fn is_same(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let r = interp.eval_binary(a.clone(), BinaryOp::Is, b.clone())?;
    truthy(interp, &r)
}

fn values_equal(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let r = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &r)
}

fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let r = interp.eval_in(container.clone(), item.clone())?;
    truthy(interp, &r)
}

fn getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    interp.eval_index(obj, key)
}

fn setitem(interp: &mut Interpreter, obj: &Value, key: Value, val: Value) -> Result<()> {
    call_method(interp, obj, "__setitem__", &[key, val])?;
    Ok(())
}

fn hasattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = builtin(interp, "hasattr", &[obj.clone(), Value::string(name)])?;
    truthy(interp, &v)
}

fn isinstance_type(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    let builtins = interp.load_module("builtins")?;
    let type_cls = interp.get_attr(&builtins, "type")?;
    let v = builtin(interp, "isinstance", &[val.clone(), type_cls])?;
    truthy(interp, &v)
}

fn isinstance_dict(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    let builtins = interp.load_module("builtins")?;
    let dict_cls = interp.get_attr(&builtins, "dict")?;
    let v = builtin(interp, "isinstance", &[val.clone(), dict_cls])?;
    truthy(interp, &v)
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

fn make_line_reader(
    interp: &mut Interpreter,
    file: String,
    lnum: i64,
    highlight: Value,
) -> Result<Value> {
    let cls = LINE_READER_CLASSES
        .with(|c| c.borrow().last().cloned())
        .ok_or_else(|| PyError::runtime("cgitb._LineReader not initialized".to_string()))?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    interp.assign_attr(inst.clone(), "_file", Value::string(file))?;
    interp.assign_attr(inst.clone(), "_lnum", Value::list(vec![Value::int(lnum)]))?;
    interp.assign_attr(inst.clone(), "_highlight", highlight)?;
    Ok(inst)
}

fn make_format_value(interp: &mut Interpreter, repr_fn: Value) -> Result<Value> {
    let cls = FORMAT_VALUE_CLASSES
        .with(|c| c.borrow().last().cloned())
        .ok_or_else(|| PyError::runtime("cgitb._FormatValue not initialized".to_string()))?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    interp.assign_attr(inst.clone(), "_repr_fn", repr_fn)?;
    Ok(inst)
}

fn line_reader_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_LINE_READER_CALL, args)?;
    let this = b.take_or_none(0);
    let file = interp.get_attr(&this, "_file")?;
    let lnum_list = interp.get_attr(&this, "_lnum")?;
    let highlight = interp.get_attr(&this, "_highlight")?;
    let cur = getitem(interp, &lnum_list, Value::int(0))?;
    let cur_i = py_int(interp, &cur)?;
    setitem(interp, &highlight, cur.clone(), Value::int(1))?;
    let linecache = dep(interp, "linecache")?;
    let res = call_method(interp, &linecache, "getline", &[file, cur]);
    setitem(interp, &lnum_list, Value::int(0), Value::int(cur_i + 1))?;
    res
}

fn format_value_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FORMAT_VALUE_CALL, args)?;
    let this = b.take_or_none(0);
    let val = b.take_or_none(1);
    let repr_fn = interp.get_attr(&this, "_repr_fn")?;
    let rendered = call_pos(interp, repr_fn, &[val])?;
    interp.eval_binary(Value::string("="), BinaryOp::Add, rendered)
}

// ---------------------------------------------------------------------------
// Formatting helpers: small, strong, grey, lookup, scanvars
// ---------------------------------------------------------------------------

fn wrap_tag(
    interp: &mut Interpreter,
    val: Value,
    open: &'static str,
    close: &'static str,
) -> Result<Value> {
    if truthy(interp, &val)? {
        let a = interp.eval_binary(Value::string(open), BinaryOp::Add, val)?;
        interp.eval_binary(a, BinaryOp::Add, Value::string(close))
    } else {
        Ok(Value::string(""))
    }
}

fn lookup_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_LOOKUP, args)?;
    let name = b.take_or_none(0);
    let frame = b.take_or_none(1);
    let locals = b.take_or_none(2);

    if contains(interp, &locals, &name)? {
        let v = getitem(interp, &locals, name)?;
        return Ok(Value::tuple(vec![Value::string("local"), v]));
    }
    let f_globals = interp.get_attr(&frame, "f_globals")?;
    if contains(interp, &f_globals, &name)? {
        let v = getitem(interp, &f_globals, name)?;
        return Ok(Value::tuple(vec![Value::string("global"), v]));
    }
    let bi_key = Value::string("__builtins__");
    if contains(interp, &f_globals, &bi_key)? {
        let builtins_obj = getitem(interp, &f_globals, bi_key)?;
        if isinstance_dict(interp, &builtins_obj)? {
            if contains(interp, &builtins_obj, &name)? {
                let v = getitem(interp, &builtins_obj, name)?;
                return Ok(Value::tuple(vec![Value::string("builtin"), v]));
            }
        } else {
            let name_str = py_str(interp, &name)?;
            if hasattr(interp, &builtins_obj, &name_str)? {
                let v = interp.get_attr(&builtins_obj, &name_str)?;
                return Ok(Value::tuple(vec![Value::string("builtin"), v]));
            }
        }
    }
    let undef = cgitb_attr(interp, "__UNDEF__")?;
    Ok(Value::tuple(vec![Value::none(), undef]))
}

fn scanvars_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_SCANVARS, args)?;
    let reader = b.take_or_none(0);
    let frame = b.take_or_none(1);
    let locals = b.take_or_none(2);

    let undef = cgitb_attr(interp, "__UNDEF__")?;
    let tokenize_mod = dep(interp, "tokenize")?;
    let tok_newline = interp.get_attr(&tokenize_mod, "NEWLINE")?;
    let tok_name = interp.get_attr(&tokenize_mod, "NAME")?;
    let keyword_mod = dep(interp, "keyword")?;
    let kwlist = interp.get_attr(&keyword_mod, "kwlist")?;
    let lookup_fn = cgitb_attr(interp, "lookup")?;

    let token_gen = call_method(interp, &tokenize_mod, "generate_tokens", &[reader])?;
    let iterator = builtin(interp, "iter", &[token_gen])?;

    let mut vars: Vec<Value> = Vec::new();
    let mut lasttoken = Value::none();
    let mut parent = Value::none();
    let mut prefix = String::new();
    let mut value = undef.clone();

    loop {
        let next_res = try_swallow(
            || builtin(interp, "next", std::slice::from_ref(&iterator)),
            |err| err.class_name_is("StopIteration"),
        )?;
        let tok_info = match next_res {
            Ok(v) => v,
            Err(_) => break,
        };
        let parts = interp.collect_iterable(&tok_info)?;
        if parts.len() < 2 {
            break;
        }
        let ttype = &parts[0];
        let token = &parts[1];
        if values_equal(interp, ttype, &tok_newline)? {
            break;
        }
        if values_equal(interp, ttype, &tok_name)? && !contains(interp, &kwlist, token)? {
            if values_equal(interp, &lasttoken, &Value::string("."))? {
                if !is_same(interp, &parent, &undef)? {
                    value = builtin(
                        interp,
                        "getattr",
                        &[parent.clone(), token.clone(), undef.clone()],
                    )?;
                    let tok_s = py_str(interp, token)?;
                    vars.push(Value::tuple(vec![
                        Value::string(format!("{prefix}{tok_s}")),
                        Value::string(prefix.clone()),
                        value.clone(),
                    ]));
                }
            } else {
                let found = call_pos(
                    interp,
                    lookup_fn.clone(),
                    &[token.clone(), frame.clone(), locals.clone()],
                )?;
                let pair = interp.collect_iterable(&found)?;
                if pair.len() == 2 {
                    let where_val = pair[0].clone();
                    value = pair[1].clone();
                    vars.push(Value::tuple(vec![token.clone(), where_val, value.clone()]));
                }
            }
        } else if values_equal(interp, token, &Value::string("."))? {
            let added = interp.eval_binary(lasttoken.clone(), BinaryOp::Add, Value::string("."))?;
            prefix.push_str(&py_str(interp, &added)?);
            parent = value.clone();
        } else {
            parent = Value::none();
            prefix.clear();
        }
        lasttoken = token.clone();
    }

    Ok(Value::list(vars))
}

// ---------------------------------------------------------------------------
// html() and text()
// ---------------------------------------------------------------------------

fn format_pyver_and_date(interp: &mut Interpreter) -> Result<(String, String)> {
    let sys_mod = dep(interp, "sys")?;
    let ver_val = interp.get_attr(&sys_mod, "version")?;
    let ver = py_str(interp, &ver_val)?;
    let first_ver = ver.split_whitespace().next().unwrap_or("");
    let exe_val = interp.get_attr(&sys_mod, "executable")?;
    let exe = py_str(interp, &exe_val)?;
    let pyver = format!("Python {first_ver}: {exe}");

    let time_mod = dep(interp, "time")?;
    let now = call_method(interp, &time_mod, "time", &[])?;
    let date_val = call_method(interp, &time_mod, "ctime", &[now])?;
    let date = py_str(interp, &date_val)?;
    Ok((pyver, date))
}

fn unpack_einfo(interp: &mut Interpreter, einfo: &Value) -> Result<(Value, Value, Value)> {
    let parts = interp.collect_iterable(einfo)?;
    if parts.len() != 3 {
        return Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected 3, got {})",
                parts.len()
            ),
        ));
    }
    Ok((parts[0].clone(), parts[1].clone(), parts[2].clone()))
}

fn html_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_HTML, args)?;
    let einfo = b.take_or_none(0);
    let context = b.take(1).unwrap_or_else(|| Value::int(5));

    let (mut etype, evalue, etb) = unpack_einfo(interp, &einfo)?;
    if isinstance_type(interp, &etype)? {
        etype = interp.get_attr(&etype, "__name__")?;
    }
    let etype_str = py_str(interp, &etype)?;
    let (pyver, date) = format_pyver_and_date(interp)?;

    let html_escape_fn = cgitb_attr(interp, "html_escape")?;
    let esc_etype_val = call_pos(interp, html_escape_fn, &[Value::string(etype_str.clone())])?;
    let esc_etype = py_str(interp, &esc_etype_val)?;

    let head = format!(
        "\n<body bgcolor=\"#f0f0f8\">\n\
<table width=\"100%\" cellspacing=0 cellpadding=2 border=0 summary=\"heading\">\n\
<tr bgcolor=\"#6622aa\">\n\
<td valign=bottom>&nbsp;<br>\n\
<font color=\"#ffffff\" face=\"helvetica, arial\">&nbsp;<br>\n\
<big><big><strong>{esc_etype}</strong></big></big></font></td>\n\
<td align=right valign=bottom>\n\
<font color=\"#ffffff\" face=\"helvetica, arial\">{pyver}<br>{date}</font></td>\n\
</tr></table>\n\
<p>A problem occurred in a Python script.  Here is the sequence of\n\
function calls leading up to the error, in the order they occurred.</p>"
    );

    let indent = format!("<tt><small>{}</small>&nbsp;</tt>", "&nbsp;".repeat(5));
    let inspect_mod = dep(interp, "inspect")?;
    let os_mod = dep(interp, "os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let pydoc_mod = dep(interp, "pydoc")?;
    let pydoc_html = interp.get_attr(&pydoc_mod, "html")?;
    let pydoc_html_repr = interp.get_attr(&pydoc_html, "repr")?;
    let scanvars_fn = cgitb_attr(interp, "scanvars")?;
    let undef = cgitb_attr(interp, "__UNDEF__")?;

    let records_val = call_method(
        interp,
        &inspect_mod,
        "getinnerframes",
        &[etb.clone(), context],
    )?;
    let records = interp.collect_iterable(&records_val)?;

    let mut frames_html = String::new();
    for rec in records {
        let parts = interp.collect_iterable(&rec)?;
        if parts.len() < 6 {
            continue;
        }
        let frame = &parts[0];
        let file_val = &parts[1];
        let lnum = py_int(interp, &parts[2])?;
        let func = py_str(interp, &parts[3])?;
        let lines_val = &parts[4];
        let index_val = &parts[5];

        let (file, link) = if truthy(interp, file_val)? {
            let abs_val = call_method(interp, &os_path, "abspath", std::slice::from_ref(file_val))?;
            let abs = py_str(interp, &abs_val)?;
            let esc_abs_val =
                call_method(interp, &pydoc_html, "escape", &[Value::string(abs.clone())])?;
            let esc_abs = py_str(interp, &esc_abs_val)?;
            let link = format!("<a href=\"file://{abs}\">{esc_abs}</a>");
            (abs, link)
        } else {
            ("?".to_string(), "?".to_string())
        };

        let argvals = call_method(
            interp,
            &inspect_mod,
            "getargvalues",
            std::slice::from_ref(frame),
        )?;
        let av_parts = interp.collect_iterable(&argvals)?;
        let (av_args, av_varargs, av_varkw, av_locals) = (
            av_parts[0].clone(),
            av_parts[1].clone(),
            av_parts[2].clone(),
            av_parts[3].clone(),
        );

        let mut call_str = String::new();
        if func != "?" {
            let esc_func_val = call_method(
                interp,
                &pydoc_html,
                "escape",
                &[Value::string(func.clone())],
            )?;
            let esc_func = py_str(interp, &esc_func_val)?;
            let strong_func = if esc_func.is_empty() {
                String::new()
            } else {
                format!("<strong>{esc_func}</strong>")
            };
            call_str = format!("in {strong_func}");
            if func != "<module>" {
                let fmt_val = make_format_value(interp, pydoc_html_repr.clone())?;
                let formatted = call_method_kw(
                    interp,
                    &inspect_mod,
                    "formatargvalues",
                    &[av_args, av_varargs, av_varkw, av_locals.clone()],
                    &[("formatvalue", fmt_val)],
                )?;
                call_str.push_str(&py_str(interp, &formatted)?);
            }
        }

        let highlight = Value::dict(PyDict::default());
        let reader = make_line_reader(interp, file, lnum, highlight.clone())?;
        let vars_val = call_pos(
            interp,
            scanvars_fn.clone(),
            &[reader, frame.clone(), av_locals],
        )?;
        let vars = interp.collect_iterable(&vars_val)?;

        let mut rows: Vec<String> = vec![format!(
            "<tr><td bgcolor=\"#d8bbff\"><big>&nbsp;</big>{link} {call_str}</td></tr>"
        )];

        if !index_val.is_none() {
            let idx = py_int(interp, index_val)?;
            let lines = interp.collect_iterable(lines_val)?;
            for (i, line_val) in (lnum - idx..).zip(lines) {
                let i_str = i.to_string();
                let pad = "&nbsp;".repeat(5usize.saturating_sub(i_str.len()));
                let num = format!("<small>{pad}{i_str}</small>&nbsp;");
                let pre_val = call_method(interp, &pydoc_html, "preformat", &[line_val])?;
                let pre = py_str(interp, &pre_val)?;
                if contains(interp, &highlight, &Value::int(i))? {
                    let row_line = format!("<tt>=&gt;{num}{pre}</tt>");
                    rows.push(format!("<tr><td bgcolor=\"#ffccee\">{row_line}</td></tr>"));
                } else {
                    let row_line = format!("<tt>&nbsp;&nbsp;{num}{pre}</tt>");
                    rows.push(format!(
                        "<tr><td><font color=\"#909090\">{row_line}</font></td></tr>"
                    ));
                }
            }
        }

        let mut seen = std::collections::HashSet::new();
        let mut dump: Vec<String> = Vec::new();
        for entry in vars {
            let ep = interp.collect_iterable(&entry)?;
            if ep.len() < 3 {
                continue;
            }
            let name = py_str(interp, &ep[0])?;
            if !seen.insert(name.clone()) {
                continue;
            }
            let where_val = &ep[1];
            let val = &ep[2];
            if !is_same(interp, val, &undef)? {
                let where_s = where_val.as_str().unwrap_or("");
                let styled_name = if where_s == "global" || where_s == "builtin" {
                    format!("<em>{where_s}</em> <strong>{name}</strong>")
                } else if where_s == "local" {
                    format!("<strong>{name}</strong>")
                } else {
                    let tail = name.rsplit('.').next().unwrap_or(&name);
                    let strong_tail = if tail.is_empty() {
                        String::new()
                    } else {
                        format!("<strong>{tail}</strong>")
                    };
                    format!("{where_s}{strong_tail}")
                };
                let rendered_val_v =
                    call_pos(interp, pydoc_html_repr.clone(), std::slice::from_ref(val))?;
                let rendered_val = py_str(interp, &rendered_val_v)?;
                dump.push(format!("{styled_name}&nbsp;= {rendered_val}"));
            } else {
                dump.push(format!("{name} <em>undefined</em>"));
            }
        }

        let joined_dump = dump.join(", ");
        let dump_cell = if joined_dump.is_empty() {
            String::new()
        } else {
            format!("<small><font color=\"#909090\">{joined_dump}</font></small>")
        };
        rows.push(format!("<tr><td>{dump_cell}</td></tr>"));
        frames_html.push_str(&format!(
            "\n<table width=\"100%\" cellspacing=0 cellpadding=0 border=0>\n{}</table>",
            rows.join("\n")
        ));
    }

    let esc_etype2_val = call_method(interp, &pydoc_html, "escape", &[Value::string(etype_str)])?;
    let esc_etype2 = py_str(interp, &esc_etype2_val)?;
    let evalue_s = py_str(interp, &evalue)?;
    let esc_evalue_val = call_method(interp, &pydoc_html, "escape", &[Value::string(evalue_s)])?;
    let esc_evalue = py_str(interp, &esc_evalue_val)?;
    let mut exception_html = format!("<p><strong>{esc_etype2}</strong>: {esc_evalue}");
    let dir_val = builtin(interp, "dir", std::slice::from_ref(&evalue))?;
    for name_val in interp.collect_iterable(&dir_val)? {
        let name = py_str(interp, &name_val)?;
        if name.starts_with('_') {
            continue;
        }
        let attr_val = interp.get_attr(&evalue, &name)?;
        let attr_repr_v = call_pos(interp, pydoc_html_repr.clone(), &[attr_val])?;
        let attr_repr = py_str(interp, &attr_repr_v)?;
        exception_html.push_str(&format!("\n<br>{indent}{name}&nbsp;=\n{attr_repr}"));
    }

    let tb_mod = dep(interp, "traceback")?;
    let tb_list = call_method(interp, &tb_mod, "format_exception", &[etype, evalue, etb])?;
    let mut raw_tb = String::new();
    for line in interp.collect_iterable(&tb_list)? {
        raw_tb.push_str(&py_str(interp, &line)?);
    }
    let esc_tb_val = call_method(interp, &pydoc_html, "escape", &[Value::string(raw_tb)])?;
    let esc_tb = py_str(interp, &esc_tb_val)?;

    let out = format!(
        "{head}{frames_html}{exception_html}\n\n\n\
<!-- The above is a description of an error in a Python program, formatted\n\
     for a web browser because the 'cgitb' module was enabled.  In case you\n\
     are not reading this in a web browser, here is the original traceback:\n\n\
{esc_tb}\n\
-->\n"
    );
    Ok(Value::string(out))
}

fn text_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_TEXT, args)?;
    let einfo = b.take_or_none(0);
    let context = b.take(1).unwrap_or_else(|| Value::int(5));

    let (mut etype, evalue, etb) = unpack_einfo(interp, &einfo)?;
    if isinstance_type(interp, &etype)? {
        etype = interp.get_attr(&etype, "__name__")?;
    }
    let etype_str = py_str(interp, &etype)?;
    let (pyver, date) = format_pyver_and_date(interp)?;

    let head = format!(
        "{etype_str}\n{pyver}\n{date}\n\n\
A problem occurred in a Python script.  Here is the sequence of\n\
function calls leading up to the error, in the order they occurred.\n"
    );

    let inspect_mod = dep(interp, "inspect")?;
    let os_mod = dep(interp, "os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let pydoc_mod = dep(interp, "pydoc")?;
    let pydoc_text = interp.get_attr(&pydoc_mod, "text")?;
    let pydoc_text_repr = interp.get_attr(&pydoc_text, "repr")?;
    let scanvars_fn = cgitb_attr(interp, "scanvars")?;
    let undef = cgitb_attr(interp, "__UNDEF__")?;

    let records_val = call_method(
        interp,
        &inspect_mod,
        "getinnerframes",
        &[etb.clone(), context],
    )?;
    let records = interp.collect_iterable(&records_val)?;

    let mut frames_text = String::new();
    for rec in records {
        let parts = interp.collect_iterable(&rec)?;
        if parts.len() < 6 {
            continue;
        }
        let frame = &parts[0];
        let file_val = &parts[1];
        let lnum = py_int(interp, &parts[2])?;
        let func = py_str(interp, &parts[3])?;
        let lines_val = &parts[4];
        let index_val = &parts[5];

        let file = if truthy(interp, file_val)? {
            let abs_val = call_method(interp, &os_path, "abspath", std::slice::from_ref(file_val))?;
            py_str(interp, &abs_val)?
        } else {
            "?".to_string()
        };

        let argvals = call_method(
            interp,
            &inspect_mod,
            "getargvalues",
            std::slice::from_ref(frame),
        )?;
        let av_parts = interp.collect_iterable(&argvals)?;
        let (av_args, av_varargs, av_varkw, av_locals) = (
            av_parts[0].clone(),
            av_parts[1].clone(),
            av_parts[2].clone(),
            av_parts[3].clone(),
        );

        let mut call_str = String::new();
        if func != "?" {
            call_str = format!("in {func}");
            if func != "<module>" {
                let fmt_val = make_format_value(interp, pydoc_text_repr.clone())?;
                let formatted = call_method_kw(
                    interp,
                    &inspect_mod,
                    "formatargvalues",
                    &[av_args, av_varargs, av_varkw, av_locals.clone()],
                    &[("formatvalue", fmt_val)],
                )?;
                call_str.push_str(&py_str(interp, &formatted)?);
            }
        }

        let highlight = Value::dict(PyDict::default());
        let reader = make_line_reader(interp, file.clone(), lnum, highlight)?;
        let vars_val = call_pos(
            interp,
            scanvars_fn.clone(),
            &[reader, frame.clone(), av_locals],
        )?;
        let vars = interp.collect_iterable(&vars_val)?;

        let mut rows: Vec<String> = vec![format!(" {file} {call_str}")];
        if !index_val.is_none() {
            let idx = py_int(interp, index_val)?;
            let lines = interp.collect_iterable(lines_val)?;
            for (i, line_val) in (lnum - idx..).zip(lines) {
                let line_s = py_str(interp, &line_val)?;
                rows.push(format!("{i:5} {}", line_s.trim_end()));
            }
        }

        let mut seen = std::collections::HashSet::new();
        let mut dump: Vec<String> = Vec::new();
        for entry in vars {
            let ep = interp.collect_iterable(&entry)?;
            if ep.len() < 3 {
                continue;
            }
            let name = py_str(interp, &ep[0])?;
            if !seen.insert(name.clone()) {
                continue;
            }
            let where_val = &ep[1];
            let val = &ep[2];
            if !is_same(interp, val, &undef)? {
                let where_s = where_val.as_str().unwrap_or("");
                let label = if where_s == "global" {
                    format!("global {name}")
                } else if where_s != "local" {
                    let tail = name.rsplit('.').next().unwrap_or(&name);
                    format!("{where_s}{tail}")
                } else {
                    name
                };
                let rendered_val_v =
                    call_pos(interp, pydoc_text_repr.clone(), std::slice::from_ref(val))?;
                let rendered_val = py_str(interp, &rendered_val_v)?;
                dump.push(format!("{label} = {rendered_val}"));
            } else {
                dump.push(format!("{name} undefined"));
            }
        }
        rows.push(dump.join("\n"));
        frames_text.push_str(&format!("\n{}\n", rows.join("\n")));
    }

    let evalue_str = py_str(interp, &evalue)?;
    let mut exception_text = format!("{etype_str}: {evalue_str}");
    let dir_val = builtin(interp, "dir", std::slice::from_ref(&evalue))?;
    for name_val in interp.collect_iterable(&dir_val)? {
        let name = py_str(interp, &name_val)?;
        let attr_val = interp.get_attr(&evalue, &name)?;
        let attr_repr_v = call_pos(interp, pydoc_text_repr.clone(), &[attr_val])?;
        let attr_repr = py_str(interp, &attr_repr_v)?;
        exception_text.push_str(&format!("\n    {name} = {attr_repr}"));
    }

    let tb_mod = dep(interp, "traceback")?;
    let tb_list = call_method(interp, &tb_mod, "format_exception", &[etype, evalue, etb])?;
    let mut raw_tb = String::new();
    for line in interp.collect_iterable(&tb_list)? {
        raw_tb.push_str(&py_str(interp, &line)?);
    }

    let out = format!(
        "{head}{frames_text}{exception_text}\n\n\
The above is a description of an error in a Python program.  Here is\n\
the original traceback:\n\n\
{raw_tb}\n"
    );
    Ok(Value::string(out))
}

// ---------------------------------------------------------------------------
// Hook & enable
// ---------------------------------------------------------------------------

fn hook_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_HOOK_INIT, args)?;
    let this = b.take_or_none(0);
    let display = b.take(1).unwrap_or_else(|| Value::int(1));
    let logdir = b.take_or_none(2);
    let context = b.take(3).unwrap_or_else(|| Value::int(5));
    let file_arg = b.take_or_none(4);
    let format = b.take(5).unwrap_or_else(|| Value::string("html"));

    let file = if truthy(interp, &file_arg)? {
        file_arg
    } else {
        let sys_mod = dep(interp, "sys")?;
        interp.get_attr(&sys_mod, "stdout")?
    };

    interp.assign_attr(this.clone(), "display", display)?;
    interp.assign_attr(this.clone(), "logdir", logdir)?;
    interp.assign_attr(this.clone(), "context", context)?;
    interp.assign_attr(this.clone(), "file", file)?;
    interp.assign_attr(this, "format", format)?;
    Ok(Value::none())
}

fn hook_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_HOOK_CALL, args)?;
    let this = b.take_or_none(0);
    let etype = b.take_or_none(1);
    let evalue = b.take_or_none(2);
    let etb = b.take_or_none(3);
    call_method(
        interp,
        &this,
        "handle",
        &[Value::tuple(vec![etype, evalue, etb])],
    )
}

fn hook_handle(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_HOOK_HANDLE, args)?;
    let this = b.take_or_none(0);
    let info_arg = b.take_or_none(1);

    let info = if truthy(interp, &info_arg)? {
        info_arg
    } else {
        let sys_mod = dep(interp, "sys")?;
        call_method(interp, &sys_mod, "exc_info", &[])?
    };

    let fmt = interp.get_attr(&this, "format")?;
    let is_html = values_equal(interp, &fmt, &Value::string("html"))?;
    let file = interp.get_attr(&this, "file")?;

    if is_html {
        let reset_fn = cgitb_attr(interp, "reset")?;
        let reset_str = call_pos(interp, reset_fn, &[])?;
        call_method(interp, &file, "write", &[reset_str])?;
    }

    let formatter = if is_html {
        cgitb_attr(interp, "html")?
    } else {
        cgitb_attr(interp, "text")?
    };
    let context = interp.get_attr(&this, "context")?;

    let mut plain = false;
    let doc_res = try_swallow(
        || call_pos(interp, formatter, &[info.clone(), context]),
        |_| true,
    )?;
    let doc = match doc_res {
        Ok(d) => py_str(interp, &d)?,
        Err(_) => {
            plain = true;
            let tb_mod = dep(interp, "traceback")?;
            let parts = interp.collect_iterable(&info)?;
            let tb_lines = call_method(interp, &tb_mod, "format_exception", &parts)?;
            let mut s = String::new();
            for line in interp.collect_iterable(&tb_lines)? {
                s.push_str(&py_str(interp, &line)?);
            }
            s
        }
    };

    let display = interp.get_attr(&this, "display")?;
    if truthy(interp, &display)? {
        if plain {
            let pydoc_mod = dep(interp, "pydoc")?;
            let pydoc_html = interp.get_attr(&pydoc_mod, "html")?;
            let esc_val =
                call_method(interp, &pydoc_html, "escape", &[Value::string(doc.clone())])?;
            let esc = py_str(interp, &esc_val)?;
            call_method(
                interp,
                &file,
                "write",
                &[Value::string(format!("<pre>{esc}</pre>\n"))],
            )?;
        } else {
            call_method(interp, &file, "write", &[Value::string(format!("{doc}\n"))])?;
        }
    } else {
        call_method(
            interp,
            &file,
            "write",
            &[Value::string("<p>A problem occurred in a Python script.\n")],
        )?;
    }

    let logdir = interp.get_attr(&this, "logdir")?;
    if !logdir.is_none() {
        let suffix = if is_html { ".html" } else { ".txt" };
        let tempfile_mod = dep(interp, "tempfile")?;
        let tmp_pair = call_method_kw(
            interp,
            &tempfile_mod,
            "mkstemp",
            &[],
            &[("suffix", Value::string(suffix)), ("dir", logdir)],
        )?;
        let pair = interp.collect_iterable(&tmp_pair)?;
        let fd = pair[0].clone();
        let path_str = py_str(interp, &pair[1])?;

        let write_res = try_swallow(
            || {
                let os_mod = dep(interp, "os")?;
                let f = call_method(interp, &os_mod, "fdopen", &[fd, Value::string("w")])?;
                let enter_res = call_method(interp, &f, "__enter__", &[]);
                let handle = enter_res.unwrap_or_else(|_| f.clone());
                let w = call_method(interp, &handle, "write", &[Value::string(doc.clone())]);
                let _ = call_method(
                    interp,
                    &f,
                    "__exit__",
                    &[Value::none(), Value::none(), Value::none()],
                );
                w?;
                Ok(())
            },
            |_| true,
        )?;
        let msg = match write_res {
            Ok(()) => format!("{path_str} contains the description of this error."),
            Err(_) => format!("Tried to save traceback to {path_str}, but failed."),
        };
        if is_html {
            call_method(
                interp,
                &file,
                "write",
                &[Value::string(format!("<p>{msg}</p>\n"))],
            )?;
        } else {
            call_method(interp, &file, "write", &[Value::string(format!("{msg}\n"))])?;
        }
    }

    let _ = try_swallow(|| call_method(interp, &file, "flush", &[]), |_| true)?;
    Ok(Value::none())
}

fn enable_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_ENABLE, args)?;
    let display = b.take(0).unwrap_or_else(|| Value::int(1));
    let logdir = b.take_or_none(1);
    let context = b.take(2).unwrap_or_else(|| Value::int(5));
    let format = b.take(3).unwrap_or_else(|| Value::string("html"));

    let hook_cls = cgitb_attr(interp, "Hook")?;
    let hook = call_kw(
        interp,
        hook_cls,
        &[],
        &[
            ("display", display),
            ("logdir", logdir),
            ("context", context),
            ("format", format),
        ],
    )?;
    let sys_mod = dep(interp, "sys")?;
    interp.assign_attr(sys_mod, "excepthook", hook)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Module post-load initialization
// ---------------------------------------------------------------------------

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Emit PEP 594 DeprecationWarning matching CPython 3.12.3
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_warn = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("'cgitb' is deprecated and slated for removal in Python 3.13"),
            dep_warn,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    // Detach hidden callback helper classes from the module namespace so
    // `dir(cgitb)` matches CPython 3.12.3 exactly.
    let (lr_cls, fv_cls, hook_cls) = {
        let mut m = module.borrow_mut();
        let lr = m.attrs.shift_remove("_LineReader");
        let fv = m.attrs.shift_remove("_FormatValue");
        let hook = m.attrs.get("Hook").cloned();
        (lr, fv, hook)
    };
    if let Some(val) = lr_cls
        && let ValueKind::PyClass(rc) = val.kind()
    {
        LINE_READER_CLASSES.with(|c| c.borrow_mut().push(Rc::clone(rc)));
    }
    if let Some(val) = fv_cls
        && let ValueKind::PyClass(rc) = val.kind()
    {
        FORMAT_VALUE_CLASSES.with(|c| c.borrow_mut().push(Rc::clone(rc)));
    }

    let inspect_mod = interp.load_module("inspect")?;
    let keyword_mod = interp.load_module("keyword")?;
    let linecache_mod = interp.load_module("linecache")?;
    let os_mod = interp.load_module("os")?;
    let pydoc_mod = interp.load_module("pydoc")?;
    let sys_mod = interp.load_module("sys")?;
    let tempfile_mod = interp.load_module("tempfile")?;
    let time_mod = interp.load_module("time")?;
    let tokenize_mod = interp.load_module("tokenize")?;
    let traceback_mod = interp.load_module("traceback")?;
    let html_mod = interp.load_module("html")?;
    let html_escape = interp.get_attr(&html_mod, "escape")?;

    {
        let mut dst = module.borrow_mut();
        dst.insert_attr("inspect".to_string(), inspect_mod);
        dst.insert_attr("keyword".to_string(), keyword_mod);
        dst.insert_attr("linecache".to_string(), linecache_mod);
        dst.insert_attr("os".to_string(), os_mod);
        dst.insert_attr("pydoc".to_string(), pydoc_mod);
        dst.insert_attr("sys".to_string(), sys_mod);
        dst.insert_attr("tempfile".to_string(), tempfile_mod);
        dst.insert_attr("time".to_string(), time_mod);
        dst.insert_attr("tokenize".to_string(), tokenize_mod);
        dst.insert_attr("traceback".to_string(), traceback_mod);
        dst.insert_attr("warnings".to_string(), warnings_mod);
        dst.insert_attr("html_escape".to_string(), html_escape);
        dst.insert_attr("__UNDEF__".to_string(), Value::list(Vec::new()));
    }

    if let Some(hook_cls) = hook_cls {
        let default_hook = call_pos(interp, hook_cls, &[])?;
        let handler_method = interp.get_attr(&default_hook, "handle")?;
        module
            .borrow_mut()
            .insert_attr("handler".to_string(), handler_method);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Module definition
// ---------------------------------------------------------------------------

pyrust_module! {
    constants {
        "__doc__" => Value::string(CGITB_DOC),
    }

    fn reset(args) -> Result<Value> {
        let _ = _interp;
        let _ = args::bind(&SIG_RESET, args)?;
        Ok(Value::string(RESET_HTML))
    }

    fn small(args) -> Result<Value> {
        let mut b = args::bind(&SIG_SMALL, args)?;
        wrap_tag(_interp, b.take_or_none(0), "<small>", "</small>")
    }

    fn strong(args) -> Result<Value> {
        let mut b = args::bind(&SIG_STRONG, args)?;
        wrap_tag(_interp, b.take_or_none(0), "<strong>", "</strong>")
    }

    fn grey(args) -> Result<Value> {
        let mut b = args::bind(&SIG_GREY, args)?;
        wrap_tag(_interp, b.take_or_none(0), "<font color=\"#909090\">", "</font>")
    }

    fn lookup(args) -> Result<Value> {
        lookup_impl(_interp, args)
    }

    fn scanvars(args) -> Result<Value> {
        scanvars_impl(_interp, args)
    }

    fn html(args) -> Result<Value> {
        html_impl(_interp, args)
    }

    fn text(args) -> Result<Value> {
        text_impl(_interp, args)
    }

    fn enable(args) -> Result<Value> {
        enable_impl(_interp, args)
    }

    class Hook {
        fn __init__(args) -> Result<Value> {
            hook_init(_interp, args)
        }

        fn __call__(args) -> Result<Value> {
            hook_call(_interp, args)
        }

        fn handle(args) -> Result<Value> {
            hook_handle(_interp, args)
        }
    }

    /// Hidden line-reader callback for `tokenize.generate_tokens`; removed from
    /// module attrs in `post_load_init`.
    class _LineReader {
        fn __call__(args) -> Result<Value> {
            line_reader_call(_interp, args)
        }
    }

    /// Hidden `formatvalue` callback for `inspect.formatargvalues`; removed from
    /// module attrs in `post_load_init`.
    class _FormatValue {
        fn __call__(args) -> Result<Value> {
            format_value_call(_interp, args)
        }
    }
}
