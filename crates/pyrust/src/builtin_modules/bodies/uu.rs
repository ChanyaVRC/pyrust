// `uu` — 100% native-Rust port of CPython 3.12.3's `Lib/uu.py`
// (PEP 594 legacy module, issue #3996).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value};

const MODULE_DOC: &str = "Implementation of the UUencode and UUdecode functions.\n\n\
encode(in_file, out_file [,name, mode], *, backtick=False)\n\
decode(in_file [, out_file, mode, quiet])\n";

const DEPRECATION_MSG: &str = "'uu' is deprecated and slated for removal in Python 3.13";

fn all_list() -> Value {
    Value::list(vec![
        Value::string("Error"),
        Value::string("encode"),
        Value::string("decode"),
    ])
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

fn raise_uu_error(interp: &mut Interpreter, msg: impl Into<String>) -> PyError {
    let msg_s = msg.into();
    if let Ok(uu_mod) = interp.load_module("uu")
        && let Ok(err_cls) = interp.get_attr(&uu_mod, "Error")
        && let Ok(inst) = call_pos(interp, err_cls, &[Value::string(&msg_s)])
    {
        return PyError::raised(inst);
    }
    PyError::named("Exception", msg_s)
}

fn close_all(interp: &mut Interpreter, files: &[Value]) {
    for f in files {
        let _ = call_method(interp, f, "close", &[]);
    }
}

fn py_len(interp: &mut Interpreter, val: &Value) -> Result<usize> {
    let n = call_pos(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(val),
    )?;
    Ok(n.as_int().unwrap_or(0).max(0) as usize)
}

fn is_binascii_error(interp: &mut Interpreter, err: &PyError) -> bool {
    if let pyrust_core::PyErrorKind::Raised(exc_val) = err.kind()
        && let Ok(ba_mod) = interp.load_module("binascii")
        && let Ok(ba_err_cls) = interp.get_attr(&ba_mod, "Error")
        && let Ok(res) = call_pos(
            interp,
            Value::builtin_function("isinstance"),
            &[exc_val.clone(), ba_err_cls],
        )
    {
        return interp.truthy_value(&res).unwrap_or(false);
    }
    err.class_name_is("Error")
}

fn error_str(interp: &mut Interpreter, err: &PyError) -> Result<String> {
    match err.kind() {
        pyrust_core::PyErrorKind::Raised(v) => interp.render_value_as_str(v),
        pyrust_core::PyErrorKind::Named(_, s)
        | pyrust_core::PyErrorKind::Class(_, s)
        | pyrust_core::PyErrorKind::Runtime(s) => Ok(s.to_string()),
        _ => Ok(err.to_string()),
    }
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let binascii_mod = interp.load_module("binascii")?;
    let os_mod = interp.load_module("os")?;
    let sys_mod = interp.load_module("sys")?;
    let warnings_mod = interp.load_module("warnings")?;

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
    m.insert_attr("binascii".to_string(), binascii_mod);
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("sys".to_string(), sys_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    Ok(())
}

pyrust_module! {
    constants {
        "__all__" => all_list(),
    }

    exception Error;

    /// Uuencode file
    fn encode(
        in_file: PyValue,
        out_file: PyValue,
        #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] mode: OptValueRef<'_>,
        #[keyword_only] #[default(OptionalArg::Omitted)] backtick: OptValueRef<'_>,
    ) -> Result<Value> {
        let mut in_f = in_file.0;
        let mut out_f = out_file.0;
        let mut name_val = name.as_value().cloned().unwrap_or_else(Value::none);
        let mut mode_val = mode.as_value().cloned().unwrap_or_else(Value::none);
        let backtick_val = backtick
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::bool_(false));
        let backtick_bool = _interp.truthy_value(&backtick_val)?;

        let mut opened_files: Vec<Value> = Vec::new();
        let result: Result<Value> = (|| {
            let sys_mod = _interp.load_module("sys")?;
            let os_mod = _interp.load_module("os")?;

            if in_f.as_str() == Some("-") {
                let stdin = _interp.get_attr(&sys_mod, "stdin")?;
                in_f = _interp.get_attr(&stdin, "buffer")?;
            } else if is_str_instance(_interp, &in_f)? {
                if name_val.is_none() {
                    let os_path = _interp.get_attr(&os_mod, "path")?;
                    let basename = _interp.get_attr(&os_path, "basename")?;
                    name_val = call_pos(_interp, basename, std::slice::from_ref(&in_f))?;
                }
                if mode_val.is_none() {
                    let stat_fn = _interp.get_attr(&os_mod, "stat")?;
                    match call_pos(_interp, stat_fn, std::slice::from_ref(&in_f)) {
                        Ok(st) => {
                            if let Ok(m) = _interp.get_attr(&st, "st_mode") {
                                mode_val = m;
                            }
                        }
                        Err(e) if e.class_name_is("AttributeError") => {}
                        Err(e) => return Err(e),
                    }
                }
                in_f = call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[in_f, Value::string("rb")],
                )?;
                opened_files.push(in_f.clone());
            }

            if out_f.as_str() == Some("-") {
                let stdout = _interp.get_attr(&sys_mod, "stdout")?;
                out_f = _interp.get_attr(&stdout, "buffer")?;
            } else if is_str_instance(_interp, &out_f)? {
                out_f = call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[out_f, Value::string("wb")],
                )?;
                opened_files.push(out_f.clone());
            }

            if name_val.is_none() {
                name_val = Value::string("-");
            }
            if mode_val.is_none() {
                mode_val = Value::int(0o666);
            }

            let name_clean = call_method(
                _interp,
                &name_val,
                "replace",
                &[Value::string("\n"), Value::string("\\n")],
            )?;
            let name_clean = call_method(
                _interp,
                &name_clean,
                "replace",
                &[Value::string("\r"), Value::string("\\r")],
            )?;
            let name_str = _interp.render_value_as_str(&name_clean)?;

            let mode_int = mode_val.as_int().ok_or_else(|| {
                PyError::named(
                    "TypeError",
                    format!(
                        "unsupported operand type(s) for &: '{}' and 'int'",
                        pyrust_core::error_type_name(&mode_val)
                    ),
                )
            })?;
            let header_str = Value::string(format!("begin {:o} {}\n", mode_int & 0o777, name_str));
            let header_bytes =
                call_method(_interp, &header_str, "encode", &[Value::string("ascii")])?;
            call_method(_interp, &out_f, "write", &[header_bytes])?;

            let binascii_mod = _interp.load_module("binascii")?;
            let b2a_uu = _interp.get_attr(&binascii_mod, "b2a_uu")?;

            let mut data = call_method(_interp, &in_f, "read", &[Value::int(45)])?;
            while py_len(_interp, &data)? > 0 {
                let encoded = call_kw(
                    _interp,
                    b2a_uu.clone(),
                    &[data],
                    &[("backtick", Value::bool_(backtick_bool))],
                )?;
                call_method(_interp, &out_f, "write", &[encoded])?;
                data = call_method(_interp, &in_f, "read", &[Value::int(45)])?;
            }

            let trailer = if backtick_bool {
                b"`\nend\n".to_vec()
            } else {
                b" \nend\n".to_vec()
            };
            call_method(_interp, &out_f, "write", &[Value::bytes(trailer)])?;
            Ok(Value::none())
        })();

        close_all(_interp, &opened_files);
        result
    }

    /// Decode uuencoded file
    fn decode(
        in_file: PyValue,
        #[default(OptionalArg::Omitted)] out_file: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] mode: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] quiet: OptValueRef<'_>,
    ) -> Result<Value> {
        let mut in_f = in_file.0;
        let mut out_f = out_file.as_value().cloned().unwrap_or_else(Value::none);
        let mut mode_val = mode.as_value().cloned().unwrap_or_else(Value::none);
        let quiet_bool = match quiet.as_value() {
            Some(v) => _interp.truthy_value(v)?,
            None => false,
        };

        let mut opened_files: Vec<Value> = Vec::new();
        let sys_mod = _interp.load_module("sys")?;
        if in_f.as_str() == Some("-") {
            let stdin = _interp.get_attr(&sys_mod, "stdin")?;
            in_f = _interp.get_attr(&stdin, "buffer")?;
        } else if is_str_instance(_interp, &in_f)? {
            in_f = call_pos(
                _interp,
                Value::builtin_function("open"),
                &[in_f, Value::string("rb")],
            )?;
            opened_files.push(in_f.clone());
        }

        let result: Result<Value> = (|| {
            let hdrfields: Vec<Value>;
            loop {
                let hdr = call_method(_interp, &in_f, "readline", &[])?;
                if !_interp.truthy_value(&hdr)? {
                    return Err(raise_uu_error(
                        _interp,
                        "No valid begin line found in input file",
                    ));
                }
                let starts = call_method(
                    _interp,
                    &hdr,
                    "startswith",
                    &[Value::bytes(b"begin".to_vec())],
                )?;
                if !_interp.truthy_value(&starts)? {
                    continue;
                }
                let split_val = call_method(
                    _interp,
                    &hdr,
                    "split",
                    &[Value::bytes(b" ".to_vec()), Value::int(2)],
                )?;
                let fields = _interp.collect_iterable(&split_val)?;
                if fields.len() == 3
                    && _interp.values_richcompare_eq(&fields[0], &Value::bytes(b"begin".to_vec()))?
                {
                    let parsed = call_pos(
                        _interp,
                        Value::builtin_function("int"),
                        &[fields[1].clone(), Value::int(8)],
                    );
                    if parsed.is_ok() {
                        hdrfields = fields;
                        break;
                    }
                }
            }

            let os_mod = _interp.load_module("os")?;
            if out_f.is_none() {
                let stripped = call_method(
                    _interp,
                    &hdrfields[2],
                    "rstrip",
                    &[Value::bytes(b" \t\r\n\x0c".to_vec())],
                )?;
                let decoded =
                    call_method(_interp, &stripped, "decode", &[Value::string("ascii")])?;
                let out_name = _interp.render_value_as_str(&decoded)?;

                let os_path = _interp.get_attr(&os_mod, "path")?;
                let exists_fn = _interp.get_attr(&os_path, "exists")?;
                let exists = call_pos(_interp, exists_fn, std::slice::from_ref(&decoded))?;
                if _interp.truthy_value(&exists)? {
                    return Err(raise_uu_error(
                        _interp,
                        format!("Cannot overwrite existing file: {out_name}"),
                    ));
                }

                let sep_val = _interp.get_attr(&os_mod, "sep")?;
                let sep = sep_val.as_str().unwrap_or("/");
                let altsep_val = _interp.get_attr(&os_mod, "altsep")?;
                let altsep = altsep_val.as_str();

                let mut traversal =
                    out_name.starts_with(sep) || out_name.contains(&format!("..{sep}"));
                if !traversal
                    && let Some(asep) = altsep
                    && !asep.is_empty()
                    && (out_name.starts_with(asep) || out_name.contains(&format!("..{asep}")))
                {
                    traversal = true;
                }
                if traversal {
                    return Err(raise_uu_error(
                        _interp,
                        format!("Refusing to write to {out_name} due to directory traversal"),
                    ));
                }
                out_f = decoded;
            }

            if mode_val.is_none() {
                mode_val = call_pos(
                    _interp,
                    Value::builtin_function("int"),
                    &[hdrfields[1].clone(), Value::int(8)],
                )?;
            }

            if out_f.as_str() == Some("-") {
                let stdout = _interp.get_attr(&sys_mod, "stdout")?;
                out_f = _interp.get_attr(&stdout, "buffer")?;
            } else if is_str_instance(_interp, &out_f)? {
                let out_path = out_f.clone();
                let fp = call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[out_path.clone(), Value::string("wb")],
                )?;
                let chmod_fn = _interp.get_attr(&os_mod, "chmod")?;
                call_pos(_interp, chmod_fn, &[out_path, mode_val.clone()])?;
                out_f = fp;
                opened_files.push(out_f.clone());
            }

            let binascii_mod = _interp.load_module("binascii")?;
            let a2b_uu = _interp.get_attr(&binascii_mod, "a2b_uu")?;
            let strip_bytes = Value::bytes(b" \t\r\n\x0c".to_vec());
            let end_bytes = Value::bytes(b"end".to_vec());

            let mut s = call_method(_interp, &in_f, "readline", &[])?;
            while _interp.truthy_value(&s)? {
                let stripped =
                    call_method(_interp, &s, "strip", std::slice::from_ref(&strip_bytes))?;
                if _interp.values_richcompare_eq(&stripped, &end_bytes)? {
                    break;
                }
                let data = match call_pos(_interp, a2b_uu.clone(), std::slice::from_ref(&s)) {
                    Ok(d) => d,
                    Err(e) if is_binascii_error(_interp, &e) => {
                        let first_byte_val =
                            call_method(_interp, &s, "__getitem__", &[Value::int(0)])?;
                        let b0 = first_byte_val.as_int().unwrap_or(0);
                        let nbytes = (((b0 - 32) & 63) * 4 + 5) / 3;
                        let slice_fn = Value::builtin_function("slice");
                        let sl = call_pos(_interp, slice_fn, &[Value::none(), Value::int(nbytes)])?;
                        let prefix = call_method(_interp, &s, "__getitem__", &[sl])?;
                        let d = call_pos(_interp, a2b_uu.clone(), &[prefix])?;
                        if !quiet_bool {
                            let stderr = _interp.get_attr(&sys_mod, "stderr")?;
                            let msg = error_str(_interp, &e)?;
                            call_method(
                                _interp,
                                &stderr,
                                "write",
                                &[Value::string(format!("Warning: {msg}\n"))],
                            )?;
                        }
                        d
                    }
                    Err(e) => return Err(e),
                };
                call_method(_interp, &out_f, "write", &[data])?;
                s = call_method(_interp, &in_f, "readline", &[])?;
            }
            if !_interp.truthy_value(&s)? {
                return Err(raise_uu_error(_interp, "Truncated input file"));
            }
            Ok(Value::none())
        })();

        close_all(_interp, &opened_files);
        result
    }

    /// uuencode/uudecode main program
    fn test() -> Result<Value> {
        let optparse_mod = _interp.load_module("optparse")?;
        let parser_cls = _interp.get_attr(&optparse_mod, "OptionParser")?;
        let parser = call_kw(
            _interp,
            parser_cls,
            &[],
            &[("usage", Value::string("usage: %prog [-d] [-t] [input [output]]"))],
        )?;
        let add_opt = _interp.get_attr(&parser, "add_option")?;
        call_kw(
            _interp,
            add_opt.clone(),
            &[Value::string("-d"), Value::string("--decode")],
            &[
                ("dest", Value::string("decode")),
                ("help", Value::string("Decode (instead of encode)?")),
                ("default", Value::bool_(false)),
                ("action", Value::string("store_true")),
            ],
        )?;
        call_kw(
            _interp,
            add_opt,
            &[Value::string("-t"), Value::string("--text")],
            &[
                ("dest", Value::string("text")),
                (
                    "help",
                    Value::string("data is text, encoded format unix-compatible text?"),
                ),
                ("default", Value::bool_(false)),
                ("action", Value::string("store_true")),
            ],
        )?;
        let parsed = call_method(_interp, &parser, "parse_args", &[])?;
        let pair = _interp.collect_iterable(&parsed)?;
        let options = pair[0].clone();
        let args = _interp.collect_iterable(&pair[1])?;

        let sys_mod = _interp.load_module("sys")?;
        let sys_exit = _interp.get_attr(&sys_mod, "exit")?;

        if args.len() > 2 {
            call_method(
                _interp,
                &parser,
                "error",
                &[Value::string("incorrect number of arguments")],
            )?;
            return call_pos(_interp, sys_exit, &[Value::int(1)]);
        }

        let stdin = _interp.get_attr(&sys_mod, "stdin")?;
        let stdout = _interp.get_attr(&sys_mod, "stdout")?;
        let mut input = _interp.get_attr(&stdin, "buffer")?;
        let mut output = _interp.get_attr(&stdout, "buffer")?;
        if !args.is_empty() {
            input = args[0].clone();
        }
        if args.len() > 1 {
            output = args[1].clone();
        }

        let uu_mod = _interp.load_module("uu")?;
        let decode_attr = _interp.get_attr(&options, "decode")?;
        let is_decode = _interp.truthy_value(&decode_attr)?;
        let text_attr = _interp.get_attr(&options, "text")?;
        let is_text = _interp.truthy_value(&text_attr)?;
        let argv_attr = _interp.get_attr(&sys_mod, "argv")?;
        let argv = _interp.collect_iterable(&argv_attr)?;
        let prog = argv.first().cloned().unwrap_or_else(|| Value::string(""));

        if is_decode {
            if is_text {
                if is_str_instance(_interp, &output)? {
                    output = call_pos(
                        _interp,
                        Value::builtin_function("open"),
                        &[output, Value::string("wb")],
                    )?;
                } else {
                    call_pos(
                        _interp,
                        Value::builtin_function("print"),
                        &[prog, Value::string(": cannot do -t to stdout")],
                    )?;
                    return call_pos(_interp, sys_exit, &[Value::int(1)]);
                }
            }
            let decode_fn = _interp.get_attr(&uu_mod, "decode")?;
            call_pos(_interp, decode_fn, &[input, output])
        } else {
            if is_text {
                if is_str_instance(_interp, &input)? {
                    input = call_pos(
                        _interp,
                        Value::builtin_function("open"),
                        &[input, Value::string("rb")],
                    )?;
                } else {
                    call_pos(
                        _interp,
                        Value::builtin_function("print"),
                        &[prog, Value::string(": cannot do -t from stdin")],
                    )?;
                    return call_pos(_interp, sys_exit, &[Value::int(1)]);
                }
            }
            let encode_fn = _interp.get_attr(&uu_mod, "encode")?;
            call_pos(_interp, encode_fn, &[input, output])
        }
    }
}
