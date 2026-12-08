// `pipes` — 100% native-Rust port of CPython 3.12.3's `Lib/pipes.py`
// (PEP 594 legacy module, issue #3996).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, render_value_repr};
use crate::value::{PyModule, Value, ValueKind};

const MODULE_DOC: &str = "Conversion pipeline templates.";
const DEPRECATION_MSG: &str = "'pipes' is deprecated and slated for removal in Python 3.13";

const FILEIN_FILEOUT: &str = "ff";
const STDIN_FILEOUT: &str = "-f";
const FILEIN_STDOUT: &str = "f-";
const STDIN_STDOUT: &str = "--";
const SOURCE: &str = ".-";
const SINK: &str = "-.";

const STEPKINDS: [&str; 6] = [
    FILEIN_FILEOUT,
    STDIN_FILEOUT,
    FILEIN_STDOUT,
    STDIN_STDOUT,
    SOURCE,
    SINK,
];

fn all_list() -> Value {
    Value::list(vec![Value::string("Template")])
}

fn stepkinds_list() -> Value {
    Value::list(STEPKINDS.iter().copied().map(Value::string).collect())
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
    interp.load_module("pipes")
}

fn is_str_instance(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    if val.as_str().is_some() {
        return Ok(true);
    }
    let str_cls = Value::builtin_function("str");
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[val.clone(), str_cls],
    )?;
    interp.truthy_value(&res)
}

fn re_search_bool(interp: &mut Interpreter, pattern: &str, text: &str) -> Result<bool> {
    let re_mod = interp.load_module("re")?;
    let search_fn = interp.get_attr(&re_mod, "search")?;
    let m = call_pos(
        interp,
        search_fn,
        &[Value::string(pattern), Value::string(text)],
    )?;
    interp.truthy_value(&m)
}

fn quote_str(interp: &mut Interpreter, s: &str) -> Result<String> {
    let self_mod = get_self_mod(interp)?;
    let quote_fn = interp.get_attr(&self_mod, "quote")?;
    let quoted = call_pos(interp, quote_fn, &[Value::string(s)])?;
    Ok(quoted.as_str().unwrap_or("").to_string())
}

fn validate_kind_in_stepkinds(interp: &mut Interpreter, kind: &Value) -> Result<Option<String>> {
    let self_mod = get_self_mod(interp)?;
    let kinds_val = interp.get_attr(&self_mod, "stepkinds")?;
    let contains = interp.get_attr(&kinds_val, "__contains__")?;
    let found = call_pos(interp, contains, std::slice::from_ref(kind))?;
    if interp.truthy_value(&found)? {
        Ok(kind.as_str().map(str::to_string))
    } else {
        Ok(None)
    }
}

fn makepipeline_impl(
    interp: &mut Interpreter,
    infile: &str,
    steps_val: &Value,
    outfile: &str,
) -> Result<String> {
    let raw_steps = interp.collect_iterable(steps_val)?;
    let mut list: Vec<[String; 4]> = Vec::with_capacity(raw_steps.len().max(1));
    for step in raw_steps {
        let pair = interp.collect_iterable(&step)?;
        if pair.len() != 2 {
            return Err(PyError::named(
                "ValueError",
                format!("expected 2-tuple (cmd, kind), got length {}", pair.len()),
            ));
        }
        let cmd = pair[0]
            .as_str()
            .ok_or_else(|| PyError::named("TypeError", "step cmd must be a string"))?
            .to_string();
        let kind = pair[1]
            .as_str()
            .ok_or_else(|| PyError::named("TypeError", "step kind must be a string"))?
            .to_string();
        list.push([String::new(), cmd, kind, String::new()]);
    }

    if list.is_empty() {
        list.push([
            String::new(),
            "cat".to_string(),
            "--".to_string(),
            String::new(),
        ]);
    }

    if list[0][2].starts_with('f') && infile.is_empty() {
        list.insert(
            0,
            [
                String::new(),
                "cat".to_string(),
                "--".to_string(),
                String::new(),
            ],
        );
    }
    list[0][0] = infile.to_string();

    if list
        .last()
        .is_some_and(|item| item[2].as_bytes().get(1) == Some(&b'f'))
        && outfile.is_empty()
    {
        list.push([
            String::new(),
            "cat".to_string(),
            "--".to_string(),
            String::new(),
        ]);
    }
    if let Some(last) = list.last_mut() {
        last[3] = outfile.to_string();
    }

    let self_mod = get_self_mod(interp)?;
    let tempfile_mod = interp.get_attr(&self_mod, "tempfile")?;
    let os_mod = interp.get_attr(&self_mod, "os")?;

    let mut garbage: Vec<String> = Vec::new();
    for i in 1..list.len() {
        let lkind_out_f = list[i - 1][2].as_bytes().get(1) == Some(&b'f');
        let rkind_in_f = list[i][2].as_bytes().first() == Some(&b'f');
        if lkind_out_f || rkind_in_f {
            let mkstemp = interp.get_attr(&tempfile_mod, "mkstemp")?;
            let pair_val = call_pos(interp, mkstemp, &[])?;
            let pair = interp.collect_iterable(&pair_val)?;
            if pair.len() != 2 {
                return Err(PyError::named(
                    "ValueError",
                    "tempfile.mkstemp() must return a (fd, name) pair",
                ));
            }
            let close_fn = interp.get_attr(&os_mod, "close")?;
            call_pos(interp, close_fn, std::slice::from_ref(&pair[0]))?;
            let temp = pair[1]
                .as_str()
                .ok_or_else(|| PyError::named("TypeError", "mkstemp path must be str"))?
                .to_string();
            garbage.push(temp.clone());
            list[i - 1][3] = temp.clone();
            list[i][0] = temp;
        }
    }

    for item in &mut list {
        let inf = item[0].clone();
        let mut cmd = item[1].clone();
        let kind = item[2].clone();
        let outf = item[3].clone();
        let k0 = kind.as_bytes().first().copied().unwrap_or(0);
        let k1 = kind.as_bytes().get(1).copied().unwrap_or(0);
        if k1 == b'f' {
            let q = quote_str(interp, &outf)?;
            cmd = format!("OUT={q}; {cmd}");
        }
        if k0 == b'f' {
            let q = quote_str(interp, &inf)?;
            cmd = format!("IN={q}; {cmd}");
        }
        if k0 == b'-' && !inf.is_empty() {
            let q = quote_str(interp, &inf)?;
            cmd = format!("{cmd} <{q}");
        }
        if k1 == b'-' && !outf.is_empty() {
            let q = quote_str(interp, &outf)?;
            cmd = format!("{cmd} >{q}");
        }
        item[1] = cmd;
    }

    let mut cmdlist = list[0][1].clone();
    for item in &list[1..] {
        let mut cmd = item[1].clone();
        let kind = &item[2];
        if item[0].is_empty() {
            if kind.contains('f') {
                cmd = format!("{{ {cmd}; }}");
            }
            cmdlist.push_str(" |\n");
            cmdlist.push_str(&cmd);
        } else {
            cmdlist.push('\n');
            cmdlist.push_str(&cmd);
        }
    }

    if !garbage.is_empty() {
        let mut rmcmd = String::from("rm -f");
        for file in &garbage {
            let q = quote_str(interp, file)?;
            rmcmd.push(' ');
            rmcmd.push_str(&q);
        }
        let trap_arg = quote_str(interp, &format!("{rmcmd}; exit"))?;
        let trapcmd = format!("trap {trap_arg} 1 2 3 13 14 15");
        cmdlist = format!("{trapcmd}\n{cmdlist}\n{rmcmd}");
    }

    Ok(cmdlist)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let os_mod = interp.load_module("os")?;
    let tempfile_mod = interp.load_module("tempfile")?;
    let warnings_mod = interp.load_module("warnings")?;
    let shlex_mod = interp.load_module("shlex")?;
    let quote_fn = interp.get_attr(&shlex_mod, "quote")?;

    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_cls = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[Value::string(DEPRECATION_MSG), dep_cls],
        &[("stacklevel", Value::int(1))],
    )?;

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("tempfile".to_string(), tempfile_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr("quote".to_string(), quote_fn);
    Ok(())
}

pyrust_module! {
    constants {
        "__all__" => all_list(),
        "FILEIN_FILEOUT" => Value::string(FILEIN_FILEOUT),
        "STDIN_FILEOUT" => Value::string(STDIN_FILEOUT),
        "FILEIN_STDOUT" => Value::string(FILEIN_STDOUT),
        "STDIN_STDOUT" => Value::string(STDIN_STDOUT),
        "SOURCE" => Value::string(SOURCE),
        "SINK" => Value::string(SINK),
        "stepkinds" => stepkinds_list(),
    }

    /// Class representing a pipeline template.
    class Template {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "debugging", Value::int(0))?;
            call_method(_interp, self_val.0, "reset", &[])?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let steps = _interp.get_attr(self_val.0, "steps")?;
            let steps_repr = render_value_repr(_interp, &steps)?;
            Ok(Value::string(format!(
                "<Template instance, steps={steps_repr}>"
            )))
        }

        fn reset(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "steps", Value::list(Vec::new()))?;
            Ok(Value::none())
        }

        fn clone(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let self_mod = get_self_mod(_interp)?;
            let tmpl_cls = _interp.get_attr(&self_mod, "Template")?;
            let t = call_pos(_interp, tmpl_cls, &[])?;
            let steps = _interp.get_attr(self_val.0, "steps")?;
            let steps_copy = match steps.kind() {
                ValueKind::List(items) => Value::list(items.to_vec()),
                _ => Value::list(_interp.collect_iterable(&steps)?),
            };
            let debugging = _interp.get_attr(self_val.0, "debugging")?;
            _interp.assign_attr(t.clone(), "steps", steps_copy)?;
            _interp.assign_attr(t.clone(), "debugging", debugging)?;
            Ok(t)
        }

        fn debug(#[positional_only] self_val: PyValueRef<'_>, flag: PyValue) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "debugging", flag.0)?;
            Ok(Value::none())
        }

        fn append(
            #[positional_only] self_val: PyValueRef<'_>,
            cmd: PyValue,
            kind: PyValue,
        ) -> Result<Value> {
            if !is_str_instance(_interp, &cmd.0)? {
                return Err(PyError::named(
                    "TypeError",
                    "Template.append: cmd must be a string",
                ));
            }
            let Some(kind_str) = validate_kind_in_stepkinds(_interp, &kind.0)? else {
                let r = render_value_repr(_interp, &kind.0)?;
                return Err(PyError::named(
                    "ValueError",
                    format!("Template.append: bad kind {r}"),
                ));
            };
            if kind_str == SOURCE {
                return Err(PyError::named(
                    "ValueError",
                    "Template.append: SOURCE can only be prepended",
                ));
            }
            let steps = _interp.get_attr(self_val.0, "steps")?;
            let steps_vec = _interp.collect_iterable(&steps)?;
            if let Some(last) = steps_vec.last() {
                let pair = _interp.collect_iterable(last)?;
                if pair.get(1).and_then(Value::as_str) == Some(SINK) {
                    return Err(PyError::named(
                        "ValueError",
                        "Template.append: already ends with SINK",
                    ));
                }
            }
            let cmd_str = _interp.render_value_as_str(&cmd.0)?;
            if kind_str.as_bytes().first() == Some(&b'f')
                && !re_search_bool(_interp, r"\$IN\b", &cmd_str)?
            {
                return Err(PyError::named(
                    "ValueError",
                    "Template.append: missing $IN in cmd",
                ));
            }
            if kind_str.as_bytes().get(1) == Some(&b'f')
                && !re_search_bool(_interp, r"\$OUT\b", &cmd_str)?
            {
                return Err(PyError::named(
                    "ValueError",
                    "Template.append: missing $OUT in cmd",
                ));
            }
            let entry = Value::tuple(vec![cmd.0, kind.0]);
            call_method(_interp, &steps, "append", &[entry])?;
            Ok(Value::none())
        }

        fn prepend(
            #[positional_only] self_val: PyValueRef<'_>,
            cmd: PyValue,
            kind: PyValue,
        ) -> Result<Value> {
            if !is_str_instance(_interp, &cmd.0)? {
                return Err(PyError::named(
                    "TypeError",
                    "Template.prepend: cmd must be a string",
                ));
            }
            let Some(kind_str) = validate_kind_in_stepkinds(_interp, &kind.0)? else {
                let r = render_value_repr(_interp, &kind.0)?;
                return Err(PyError::named(
                    "ValueError",
                    format!("Template.prepend: bad kind {r}"),
                ));
            };
            if kind_str == SINK {
                return Err(PyError::named(
                    "ValueError",
                    "Template.prepend: SINK can only be appended",
                ));
            }
            let steps = _interp.get_attr(self_val.0, "steps")?;
            let steps_vec = _interp.collect_iterable(&steps)?;
            if let Some(first) = steps_vec.first() {
                let pair = _interp.collect_iterable(first)?;
                if pair.get(1).and_then(Value::as_str) == Some(SOURCE) {
                    return Err(PyError::named(
                        "ValueError",
                        "Template.prepend: already begins with SOURCE",
                    ));
                }
            }
            let cmd_str = _interp.render_value_as_str(&cmd.0)?;
            if kind_str.as_bytes().first() == Some(&b'f')
                && !re_search_bool(_interp, r"\$IN\b", &cmd_str)?
            {
                return Err(PyError::named(
                    "ValueError",
                    "Template.prepend: missing $IN in cmd",
                ));
            }
            if kind_str.as_bytes().get(1) == Some(&b'f')
                && !re_search_bool(_interp, r"\$OUT\b", &cmd_str)?
            {
                return Err(PyError::named(
                    "ValueError",
                    "Template.prepend: missing $OUT in cmd",
                ));
            }
            let entry = Value::tuple(vec![cmd.0, kind.0]);
            call_method(_interp, &steps, "insert", &[Value::int(0), entry])?;
            Ok(Value::none())
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            file: PyValue,
            rw: PyValue,
        ) -> Result<Value> {
            if rw.0.as_str() == Some("r") {
                return call_method(_interp, self_val.0, "open_r", &[file.0]);
            }
            if rw.0.as_str() == Some("w") {
                return call_method(_interp, self_val.0, "open_w", &[file.0]);
            }
            let r = render_value_repr(_interp, &rw.0)?;
            Err(PyError::named(
                "ValueError",
                format!("Template.open: rw must be 'r' or 'w', not {r}"),
            ))
        }

        fn open_r(#[positional_only] self_val: PyValueRef<'_>, file: PyValue) -> Result<Value> {
            let steps = _interp.get_attr(self_val.0, "steps")?;
            let steps_vec = _interp.collect_iterable(&steps)?;
            if steps_vec.is_empty() {
                return call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[file.0, Value::string("r")],
                );
            }
            if let Some(last) = steps_vec.last() {
                let pair = _interp.collect_iterable(last)?;
                if pair.get(1).and_then(Value::as_str) == Some(SINK) {
                    return Err(PyError::named(
                        "ValueError",
                        "Template.open_r: pipeline ends width SINK",
                    ));
                }
            }
            let cmd = call_method(
                _interp,
                self_val.0,
                "makepipeline",
                &[file.0, Value::string("")],
            )?;
            let os_mod = _interp.load_module("os")?;
            let popen = _interp.get_attr(&os_mod, "popen")?;
            call_pos(_interp, popen, &[cmd, Value::string("r")])
        }

        fn open_w(#[positional_only] self_val: PyValueRef<'_>, file: PyValue) -> Result<Value> {
            let steps = _interp.get_attr(self_val.0, "steps")?;
            let steps_vec = _interp.collect_iterable(&steps)?;
            if steps_vec.is_empty() {
                return call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[file.0, Value::string("w")],
                );
            }
            if let Some(first) = steps_vec.first() {
                let pair = _interp.collect_iterable(first)?;
                if pair.get(1).and_then(Value::as_str) == Some(SOURCE) {
                    return Err(PyError::named(
                        "ValueError",
                        "Template.open_w: pipeline begins with SOURCE",
                    ));
                }
            }
            let cmd = call_method(
                _interp,
                self_val.0,
                "makepipeline",
                &[Value::string(""), file.0],
            )?;
            let os_mod = _interp.load_module("os")?;
            let popen = _interp.get_attr(&os_mod, "popen")?;
            call_pos(_interp, popen, &[cmd, Value::string("w")])
        }

        fn copy(
            #[positional_only] self_val: PyValueRef<'_>,
            infile: PyValue,
            outfile: PyValue,
        ) -> Result<Value> {
            let cmd = call_method(_interp, self_val.0, "makepipeline", &[infile.0, outfile.0])?;
            let os_mod = _interp.load_module("os")?;
            let system = _interp.get_attr(&os_mod, "system")?;
            call_pos(_interp, system, &[cmd])
        }

        fn makepipeline(
            #[positional_only] self_val: PyValueRef<'_>,
            infile: PyStr<'_>,
            outfile: PyStr<'_>,
        ) -> Result<Value> {
            let steps = _interp.get_attr(self_val.0, "steps")?;
            let mut cmd = makepipeline_impl(_interp, &infile.0, &steps, &outfile.0)?;
            let debugging = _interp.get_attr(self_val.0, "debugging")?;
            if _interp.truthy_value(&debugging)? {
                call_pos(
                    _interp,
                    Value::builtin_function("print"),
                    &[Value::string(&cmd)],
                )?;
                cmd = format!("set -x; {cmd}");
            }
            Ok(Value::string(cmd))
        }
    }

    fn makepipeline(infile: PyStr<'_>, steps: PyValueRef<'_>, outfile: PyStr<'_>) -> Result<Value> {
        let cmd = makepipeline_impl(_interp, &infile.0, steps.0, &outfile.0)?;
        Ok(Value::string(cmd))
    }
}
