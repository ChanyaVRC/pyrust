// `xmlrpc.server` module — 100% native-Rust Python 3.12 XML-RPC server
// implementation using PyRust's expanded macro toolkit (`pyrust_module!`,
// `class`, `#[native_state]`, `link_class_bases` in `post_load_init`).
//
// Provides `resolve_dotted_attribute`, `list_public_methods`,
// `SimpleXMLRPCDispatcher`, `SimpleXMLRPCRequestHandler`,
// `SimpleXMLRPCServer`, `MultiPathXMLRPCServer`, `CGIXMLRPCRequestHandler`,
// `ServerHTMLDoc`, `XMLRPCDocGenerator`, `DocXMLRPCRequestHandler`,
// `DocXMLRPCServer`, and `DocCGIXMLRPCRequestHandler`.
//
// Reference: <https://docs.python.org/3/library/xmlrpc.server.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr, value_type_name_str};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

const AEPATTERN_SRC: &str = r"
                            \s* ([^\s;]+) \s*            #content-coding
                            (;\s* q \s*=\s* ([0-9\.]+))? #q
                            ";

const MARKUP_PATTERN_SRC: &str = r"\b((http|https|ftp)://\S+[\w/]|RFC[- ]?(\d+)|PEP[- ]?(\d+)|(self\.)?((?:\w|\.)+))\b";

const PYDOC_CSS: &[u8] = br#"/*
    CSS file for pydoc.

    Contents of this file are subject to change without notice.

*/

body {
    background-color: #f0f0f8;
}

table.heading tr {
    background-color: #7799ee;
}

.decor {
    color: #ffffff;
}

.title-decor {
    background-color: #ffc8d8;
    color: #000000;
}

.pkg-content-decor {
    background-color: #aa55cc;
}

.index-decor {
    background-color: #ee77aa;
}

.functions-decor {
    background-color: #eeaa77;
}

.data-decor {
    background-color: #55aa55;
}

.author-decor {
    background-color: #7799ee;
}

.credits-decor {
    background-color: #7799ee;
}

.error-decor {
    background-color: #bb0000;
}

.grey {
    color: #909090;
}

.white {
    color: #ffffff;
}

.repr {
    color: #c040c0;
}

table.heading tr td.title {
    vertical-align: bottom;
}

table.heading tr td.extra {
    vertical-align: bottom;
    text-align: right;
}

.heading-text {
    font-family: helvetica, arial;
}

.bigsection {
    font-size: larger;
}

.title {
    font-size: x-large;
}

.code {
    font-family: monospace;
}

table {
    width: 100%;
    border-spacing : 0;
    border-collapse : collapse;
    border: 0;
}

td {
    padding: 2;
}

td.section-title {
    vertical-align: bottom;
}

td.multicolumn {
    width: 25%;
    vertical-align: bottom;
}

td.singlecolumn {
    width: 100%;
}
"#;

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_args(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded = Vec::with_capacity(pos.len() + kw.len());
    for value in pos {
        expanded.push(ExpandedCallArg {
            name: None,
            value: value.clone(),
        });
    }
    for (name, value) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*name).to_string()),
            value: value.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(interp: &mut Interpreter, obj: &Value, name: &str, args: &[Value]) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_pos(interp, m, args)
}

fn call_method_args(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_args(interp, m, pos, kw)
}

fn get_attr_truthy(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = interp.get_attr(obj, name)?;
    interp.truthy_value(&v)
}

fn xs_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("xmlrpc.server")?;
    interp.get_attr(&m, name)
}

fn xc_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("xmlrpc.client")?;
    interp.get_attr(&m, name)
}

fn is_py_instance(interp: &mut Interpreter, val: &Value, cls: &Value) -> Result<bool> {
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[val.clone(), cls.clone()],
    )?;
    interp.truthy_value(&res)
}

fn format_exc_fault_string(interp: &mut Interpreter, exc: &Value) -> Result<String> {
    let ty = call_pos(
        interp,
        Value::builtin_function("type"),
        std::slice::from_ref(exc),
    )?;
    let ty_s = call_pos(interp, Value::builtin_function("str"), &[ty])?;
    let exc_s = call_pos(interp, Value::builtin_function("str"), std::slice::from_ref(exc))?;
    let ty_str = ty_s
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| value_type_name_str(exc).into_owned());
    Ok(format!(
        "{ty_str}:{}",
        exc_s.as_str().unwrap_or_default()
    ))
}

fn slice_py_str(s: &str, start_char: usize, end_char: Option<usize>) -> &str {
    let start_byte = s
        .char_indices()
        .nth(start_char)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    match end_char {
        Some(ec) => {
            let end_byte = s
                .char_indices()
                .nth(ec)
                .map(|(i, _)| i)
                .unwrap_or(s.len());
            if start_byte <= end_byte {
                &s[start_byte..end_byte]
            } else {
                ""
            }
        }
        None => &s[start_byte..],
    }
}

fn resolve_dotted_attr_impl(
    interp: &mut Interpreter,
    obj: &Value,
    attr: &str,
    allow_dotted_names: bool,
) -> Result<Value> {
    let attrs: Vec<&str> = if allow_dotted_names {
        attr.split('.').collect()
    } else {
        vec![attr]
    };
    let mut cur = obj.clone();
    for seg in attrs {
        if seg.starts_with('_') {
            return Err(PyError::named(
                "AttributeError",
                format!("attempt to access private attribute \"{seg}\""),
            ));
        }
        cur = interp.get_attr(&cur, seg)?;
    }
    Ok(cur)
}

fn list_public_methods_impl(interp: &mut Interpreter, obj: &Value) -> Result<Vec<String>> {
    let dir_val = call_pos(
        interp,
        Value::builtin_function("dir"),
        std::slice::from_ref(obj),
    )?;
    let mut methods = Vec::new();
    for item in interp.collect_iterable(&dir_val)? {
        let Some(name) = item.as_str() else {
            continue;
        };
        if name.starts_with('_') {
            continue;
        }
        if let Ok(attr) = interp.get_attr(obj, name) {
            let is_call = call_pos(interp, Value::builtin_function("callable"), &[attr])?;
            if interp.truthy_value(&is_call)? {
                methods.push(name.to_string());
            }
        }
    }
    methods.sort();
    Ok(methods)
}

fn cgi_write_response(interp: &mut Interpreter, headers: &[String], body: Value) -> Result<()> {
    for h in headers {
        call_pos(
            interp,
            Value::builtin_function("print"),
            &[Value::string(h.as_str())],
        )?;
    }
    call_pos(interp, Value::builtin_function("print"), &[])?;
    let sys_mod = interp.load_module("sys")?;
    let stdout = interp.get_attr(&sys_mod, "stdout")?;
    call_method(interp, &stdout, "flush", &[])?;
    let buffer = interp.get_attr(&stdout, "buffer")?;
    call_method(interp, &buffer, "write", &[body])?;
    call_method(interp, &buffer, "flush", &[])?;
    Ok(())
}

struct RegisterDecoratorState {
    dispatcher: Value,
    name: Value,
}

/// Wire cross-module base classes, `SimpleXMLRPCRequestHandler.aepattern`,
/// and CPython 3.12.3 module-level re-exports.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let http_srv_mod = interp.load_module("http.server")?;
    let http_mod = interp.load_module("http")?;
    let ss_mod = interp.load_module("socketserver")?;
    let pydoc_mod = interp.load_module("pydoc")?;
    let re_mod = interp.load_module("re")?;
    let xc_mod = interp.load_module("xmlrpc.client")?;
    let functools_mod = interp.load_module("functools")?;
    let inspect_mod = interp.load_module("inspect")?;
    let html_mod = interp.load_module("html")?;
    let sys_mod = interp.load_module("sys")?;
    let os_mod = interp.load_module("os")?;
    let tb_mod = interp.load_module("traceback")?;
    let fcntl_val = interp.load_module("fcntl").unwrap_or_else(|_| Value::none());

    let base_req_h = interp.get_attr(&http_srv_mod, "BaseHTTPRequestHandler")?;
    let tcp_srv = interp.get_attr(&ss_mod, "TCPServer")?;
    let html_doc_cls = interp.get_attr(&pydoc_mod, "HTMLDoc")?;

    let (
        req_h_val,
        srv_val,
        mp_srv_val,
        cgi_h_val,
        disp_val,
        html_srv_doc_val,
        doc_gen_val,
        doc_req_val,
        doc_srv_val,
        doc_cgi_val,
    ) = {
        let m = module.borrow();
        (
            m.attrs.get("SimpleXMLRPCRequestHandler").cloned(),
            m.attrs.get("SimpleXMLRPCServer").cloned(),
            m.attrs.get("MultiPathXMLRPCServer").cloned(),
            m.attrs.get("CGIXMLRPCRequestHandler").cloned(),
            m.attrs.get("SimpleXMLRPCDispatcher").cloned(),
            m.attrs.get("ServerHTMLDoc").cloned(),
            m.attrs.get("XMLRPCDocGenerator").cloned(),
            m.attrs.get("DocXMLRPCRequestHandler").cloned(),
            m.attrs.get("DocXMLRPCServer").cloned(),
            m.attrs.get("DocCGIXMLRPCRequestHandler").cloned(),
        )
    };

    // SimpleXMLRPCRequestHandler -> http.server.BaseHTTPRequestHandler
    if let (Some(rh), ValueKind::PyClass(base_rc)) = (req_h_val.as_ref(), base_req_h.kind())
        && let ValueKind::PyClass(rh_rc) = rh.kind()
    {
        link_class_bases(rh_rc, vec![Rc::clone(base_rc)]);
        let verbose_flag = interp.get_attr(&re_mod, "VERBOSE")?;
        let icase_flag = interp.get_attr(&re_mod, "IGNORECASE")?;
        let flags = interp.eval_binary(verbose_flag, BinaryOp::BitOr, icase_flag)?;
        let compile_fn = interp.get_attr(&re_mod, "compile")?;
        let aepattern = call_pos(interp, compile_fn, &[Value::string(AEPATTERN_SRC), flags])?;
        rh_rc
            .borrow_mut()
            .attrs
            .insert("aepattern".to_string(), aepattern);
        rh_rc.borrow().bump_mutation_version();
    }

    // SimpleXMLRPCServer -> (socketserver.TCPServer, SimpleXMLRPCDispatcher)
    if let (Some(srv), ValueKind::PyClass(tcp_rc), Some(disp)) =
        (srv_val.as_ref(), tcp_srv.kind(), disp_val.as_ref())
        && let (ValueKind::PyClass(srv_rc), ValueKind::PyClass(disp_rc)) = (srv.kind(), disp.kind())
    {
        link_class_bases(srv_rc, vec![Rc::clone(tcp_rc), Rc::clone(disp_rc)]);
    }

    // MultiPathXMLRPCServer -> SimpleXMLRPCServer
    if let (Some(mp), Some(srv)) = (mp_srv_val.as_ref(), srv_val.as_ref())
        && let (ValueKind::PyClass(mp_rc), ValueKind::PyClass(srv_rc)) = (mp.kind(), srv.kind())
    {
        link_class_bases(mp_rc, vec![Rc::clone(srv_rc)]);
    }

    // CGIXMLRPCRequestHandler -> SimpleXMLRPCDispatcher
    if let (Some(cgi), Some(disp)) = (cgi_h_val.as_ref(), disp_val.as_ref())
        && let (ValueKind::PyClass(cgi_rc), ValueKind::PyClass(disp_rc)) = (cgi.kind(), disp.kind())
    {
        link_class_bases(cgi_rc, vec![Rc::clone(disp_rc)]);
    }

    // ServerHTMLDoc -> pydoc.HTMLDoc
    if let (Some(shd), ValueKind::PyClass(hd_rc)) = (html_srv_doc_val.as_ref(), html_doc_cls.kind())
        && let ValueKind::PyClass(shd_rc) = shd.kind()
    {
        link_class_bases(shd_rc, vec![Rc::clone(hd_rc)]);
    }

    // DocXMLRPCRequestHandler -> SimpleXMLRPCRequestHandler
    if let (Some(drh), Some(rh)) = (doc_req_val.as_ref(), req_h_val.as_ref())
        && let (ValueKind::PyClass(drh_rc), ValueKind::PyClass(rh_rc)) = (drh.kind(), rh.kind())
    {
        link_class_bases(drh_rc, vec![Rc::clone(rh_rc)]);
    }

    // DocXMLRPCServer -> (SimpleXMLRPCServer, XMLRPCDocGenerator)
    if let (Some(dsrv), Some(srv), Some(dg)) =
        (doc_srv_val.as_ref(), srv_val.as_ref(), doc_gen_val.as_ref())
        && let (ValueKind::PyClass(dsrv_rc), ValueKind::PyClass(srv_rc), ValueKind::PyClass(dg_rc)) =
            (dsrv.kind(), srv.kind(), dg.kind())
    {
        link_class_bases(dsrv_rc, vec![Rc::clone(srv_rc), Rc::clone(dg_rc)]);
    }

    // DocCGIXMLRPCRequestHandler -> (CGIXMLRPCRequestHandler, XMLRPCDocGenerator)
    if let (Some(dcgi), Some(cgi), Some(dg)) =
        (doc_cgi_val.as_ref(), cgi_h_val.as_ref(), doc_gen_val.as_ref())
        && let (ValueKind::PyClass(dcgi_rc), ValueKind::PyClass(cgi_rc), ValueKind::PyClass(dg_rc)) =
            (dcgi.kind(), cgi.kind(), dg.kind())
    {
        link_class_bases(dcgi_rc, vec![Rc::clone(cgi_rc), Rc::clone(dg_rc)]);
    }

    // Re-exports from CPython Lib/xmlrpc/server.py
    let fault = interp.get_attr(&xc_mod, "Fault")?;
    let dumps = interp.get_attr(&xc_mod, "dumps")?;
    let loads = interp.get_attr(&xc_mod, "loads")?;
    let gzip_encode = interp.get_attr(&xc_mod, "gzip_encode")?;
    let gzip_decode = interp.get_attr(&xc_mod, "gzip_decode")?;
    let partial = interp.get_attr(&functools_mod, "partial")?;
    let signature = interp.get_attr(&inspect_mod, "signature")?;

    {
        let mut m = module.borrow_mut();
        m.insert_attr("Fault".to_string(), fault);
        m.insert_attr("dumps".to_string(), dumps);
        m.insert_attr("loads".to_string(), loads);
        m.insert_attr("gzip_encode".to_string(), gzip_encode);
        m.insert_attr("gzip_decode".to_string(), gzip_decode);
        m.insert_attr("BaseHTTPRequestHandler".to_string(), base_req_h);
        m.insert_attr("partial".to_string(), partial);
        m.insert_attr("signature".to_string(), signature);
        m.insert_attr("html".to_string(), html_mod);
        m.insert_attr("http".to_string(), http_mod);
        m.insert_attr("socketserver".to_string(), ss_mod);
        m.insert_attr("sys".to_string(), sys_mod);
        m.insert_attr("os".to_string(), os_mod);
        m.insert_attr("re".to_string(), re_mod);
        m.insert_attr("pydoc".to_string(), pydoc_mod);
        m.insert_attr("traceback".to_string(), tb_mod);
        m.insert_attr("fcntl".to_string(), fcntl_val);
    }

    Ok(())
}

pyrust_module! {
    fn resolve_dotted_attribute(
        obj: PyValue,
        attr: PyStr<'_>,
        #[default(true.into())] allow_dotted_names: PyBool,
    ) -> Result<Value> {
        resolve_dotted_attr_impl(_interp, &obj.0, &attr.0, allow_dotted_names.0)
    }

    fn list_public_methods(obj: PyValue) -> Result<Value> {
        let methods = list_public_methods_impl(_interp, &obj.0)?;
        Ok(Value::list(methods.into_iter().map(Value::string).collect()))
    }

    #[native_state(RegisterDecoratorState)]
    class _RegisterFunctionDecorator {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            dispatcher: PyValue,
            name: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                RegisterDecoratorState {
                    dispatcher: dispatcher.0,
                    name: name.0,
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(#[positional_only] self_val: PyValueRef<'_>, func: PyValue) -> Result<Value> {
            let (disp, name) = with_state(self_val.0, |st| {
                Ok((st.dispatcher.clone(), st.name.clone()))
            })?;
            call_method(_interp, &disp, "register_function", &[func.0, name])
        }
    }

    class SimpleXMLRPCDispatcher {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(false.into())] allow_none: PyBool,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(false.into())] use_builtin_types: PyBool,
        ) -> Result<Value> {
            let enc = match encoding.as_value() {
                Some(v) if _interp.truthy_value(v)? => v.clone(),
                _ => Value::string("utf-8"),
            };
            _interp.assign_attr(self_val.0.clone(), "funcs", Value::dict(PyDict::default()))?;
            _interp.assign_attr(self_val.0.clone(), "instance", Value::none())?;
            _interp.assign_attr(
                self_val.0.clone(),
                "allow_none",
                Value::bool_(allow_none.0),
            )?;
            _interp.assign_attr(self_val.0.clone(), "encoding", enc)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "use_builtin_types",
                Value::bool_(use_builtin_types.0),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "allow_dotted_names",
                Value::bool_(false),
            )?;
            Ok(Value::none())
        }

        fn register_instance(
            #[positional_only] self_val: PyValueRef<'_>,
            instance: PyValue,
            #[default(false.into())] allow_dotted_names: PyBool,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "instance", instance.0)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "allow_dotted_names",
                Value::bool_(allow_dotted_names.0),
            )?;
            Ok(Value::none())
        }

        fn register_function(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] function: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        ) -> Result<Value> {
            let func_opt = function.as_value().filter(|v| !v.is_none());
            let name_val = name.as_value().cloned().unwrap_or_else(Value::none);
            let Some(func) = func_opt else {
                let dec_cls = xs_attr(_interp, "_RegisterFunctionDecorator")?;
                return call_pos(_interp, dec_cls, &[self_val.0.clone(), name_val]);
            };
            let fn_name = if let Some(ns) = name_val.as_str() {
                ns.to_string()
            } else {
                _interp
                    .get_attr(func, "__name__")?
                    .as_str()
                    .ok_or_else(|| PyError::named("TypeError", "function has no __name__"))?
                    .to_string()
            };
            let funcs = _interp.get_attr(self_val.0, "funcs")?;
            funcs.dict_insert(PyKey::str_from(&fn_name), func.clone())?;
            Ok(func.clone())
        }

        fn register_introspection_functions(
            #[positional_only] self_val: PyValueRef<'_>,
        ) -> Result<Value> {
            let funcs = _interp.get_attr(self_val.0, "funcs")?;
            for (rpc_name, method_name) in [
                ("system.listMethods", "system_listMethods"),
                ("system.methodSignature", "system_methodSignature"),
                ("system.methodHelp", "system_methodHelp"),
            ] {
                let bound = _interp.get_attr(self_val.0, method_name)?;
                funcs.dict_insert(PyKey::str_from(rpc_name), bound)?;
            }
            Ok(Value::none())
        }

        fn register_multicall_functions(
            #[positional_only] self_val: PyValueRef<'_>,
        ) -> Result<Value> {
            let funcs = _interp.get_attr(self_val.0, "funcs")?;
            let bound = _interp.get_attr(self_val.0, "system_multicall")?;
            funcs.dict_insert(PyKey::str_from("system.multicall"), bound)?;
            Ok(Value::none())
        }

        fn _marshaled_dispatch(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
            #[default(OptionalArg::Omitted)] dispatch_method: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] _path: OptValueRef<'_>,
        ) -> Result<Value> {
            let use_bt = _interp.get_attr(self_val.0, "use_builtin_types")?;
            let loads_fn = xc_attr(_interp, "loads")?;
            let dumps_fn = xc_attr(_interp, "dumps")?;
            let allow_none = _interp.get_attr(self_val.0, "allow_none")?;
            let encoding = _interp.get_attr(self_val.0, "encoding")?;
            let fault_cls = xc_attr(_interp, "Fault")?;

            let dispatch_res: Result<Value> = (|| {
                let parsed = call_args(
                    _interp,
                    loads_fn,
                    &[data.0],
                    &[("use_builtin_types", use_bt)],
                )?;
                let pair = _interp.collect_iterable(&parsed)?;
                let params = pair[0].clone();
                let method = pair[1].clone();
                let response = match dispatch_method.as_value() {
                    Some(dm) if !dm.is_none() => call_pos(_interp, dm.clone(), &[method, params])?,
                    _ => call_method(_interp, self_val.0, "_dispatch", &[method, params])?,
                };
                call_args(
                    _interp,
                    dumps_fn.clone(),
                    &[Value::tuple(vec![response])],
                    &[
                        ("methodresponse", Value::int(1)),
                        ("allow_none", allow_none.clone()),
                        ("encoding", encoding.clone()),
                    ],
                )
            })();

            let xml_str = match dispatch_res {
                Ok(s) => s,
                Err(err) => {
                    let exc = _interp.materialize_pyerror(err)?;
                    let fault_obj = if is_py_instance(_interp, &exc, &fault_cls)? {
                        exc
                    } else {
                        let full = format_exc_fault_string(_interp, &exc)?;
                        call_pos(_interp, fault_cls, &[Value::int(1), Value::string(full)])?
                    };
                    call_args(
                        _interp,
                        dumps_fn,
                        &[fault_obj],
                        &[("allow_none", allow_none), ("encoding", encoding.clone())],
                    )?
                }
            };
            call_method(
                _interp,
                &xml_str,
                "encode",
                &[encoding, Value::string("xmlcharrefreplace")],
            )
        }

        #[py_name = "system_listMethods"]
        fn system_list_methods(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let mut methods: Vec<String> = Vec::new();
            let funcs = _interp.get_attr(self_val.0, "funcs")?;
            if let Some(d) = funcs.as_dict() {
                for (k, _) in d.iter() {
                    if let PyKey::Str(sv) = k
                        && let Some(ks) = sv.as_str()
                    {
                        methods.push(ks.to_string());
                    }
                }
            }
            let inst = _interp.get_attr(self_val.0, "instance")?;
            if !inst.is_none() {
                if let Ok(lm) = _interp.get_attr(&inst, "_listMethods") {
                    let extra = call_pos(_interp, lm, &[])?;
                    for item in _interp.collect_iterable(&extra)? {
                        if let Some(s) = item.as_str()
                            && !methods.iter().any(|m| m == s)
                        {
                            methods.push(s.to_string());
                        }
                    }
                } else if _interp.get_attr(&inst, "_dispatch").is_err() {
                    for s in list_public_methods_impl(_interp, &inst)? {
                        if !methods.iter().any(|m| m == &s) {
                            methods.push(s);
                        }
                    }
                }
            }
            methods.sort();
            Ok(Value::list(methods.into_iter().map(Value::string).collect()))
        }

        #[py_name = "system_methodSignature"]
        fn system_method_signature(
            #[positional_only] _self: PyValueRef<'_>,
            _method_name: PyStr<'_>,
        ) -> Result<Value> {
            Ok(Value::string("signatures not supported"))
        }

        #[py_name = "system_methodHelp"]
        fn system_method_help(
            #[positional_only] self_val: PyValueRef<'_>,
            method_name: PyStr<'_>,
        ) -> Result<Value> {
            let funcs = _interp.get_attr(self_val.0, "funcs")?;
            let method = funcs
                .as_dict()
                .and_then(|d| d.get(&PyKey::str_from(&method_name.0)).cloned());
            let target = match method {
                Some(f) => Some(f),
                None => {
                    let inst = _interp.get_attr(self_val.0, "instance")?;
                    if !inst.is_none() {
                        if let Ok(mh) = _interp.get_attr(&inst, "_methodHelp") {
                            return call_pos(
                                _interp,
                                mh,
                                &[Value::string(method_name.0.as_ref())],
                            );
                        }
                        if _interp.get_attr(&inst, "_dispatch").is_err() {
                            let dotted =
                                get_attr_truthy(_interp, self_val.0, "allow_dotted_names")?;
                            resolve_dotted_attr_impl(_interp, &inst, &method_name.0, dotted).ok()
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            };
            if let Some(obj) = target {
                let pydoc_mod = _interp.load_module("pydoc")?;
                let getdoc_fn = _interp.get_attr(&pydoc_mod, "getdoc")?;
                return call_pos(_interp, getdoc_fn, &[obj]);
            }
            Ok(Value::string(""))
        }

        fn system_multicall(
            #[positional_only] self_val: PyValueRef<'_>,
            call_list: PyValue,
        ) -> Result<Value> {
            let mut results: Vec<Value> = Vec::new();
            let fault_cls = xc_attr(_interp, "Fault")?;
            for entry in _interp.collect_iterable(&call_list.0)? {
                let d = entry
                    .as_dict()
                    .ok_or_else(|| PyError::named("TypeError", "multicall entry must be dict"))?;
                let method_name = d
                    .get(&PyKey::str_from("methodName"))
                    .cloned()
                    .ok_or_else(|| PyError::named("KeyError", "'methodName'"))?;
                let params = d
                    .get(&PyKey::str_from("params"))
                    .cloned()
                    .ok_or_else(|| PyError::named("KeyError", "'params'"))?;
                match call_method(_interp, self_val.0, "_dispatch", &[method_name, params]) {
                    Ok(v) => results.push(Value::list(vec![v])),
                    Err(err) => {
                        let exc = _interp.materialize_pyerror(err)?;
                        let mut fd = PyDict::default();
                        if is_py_instance(_interp, &exc, &fault_cls)? {
                            fd.insert(
                                PyKey::str_from("faultCode"),
                                _interp.get_attr(&exc, "faultCode")?,
                            );
                            fd.insert(
                                PyKey::str_from("faultString"),
                                _interp.get_attr(&exc, "faultString")?,
                            );
                        } else {
                            let full = format_exc_fault_string(_interp, &exc)?;
                            fd.insert(PyKey::str_from("faultCode"), Value::int(1));
                            fd.insert(PyKey::str_from("faultString"), Value::string(full));
                        }
                        results.push(Value::dict(fd));
                    }
                }
            }
            Ok(Value::list(results))
        }

        fn _dispatch(
            #[positional_only] self_val: PyValueRef<'_>,
            method: PyStr<'_>,
            params: PyValue,
        ) -> Result<Value> {
            let funcs = _interp.get_attr(self_val.0, "funcs")?;
            let found = funcs
                .as_dict()
                .and_then(|d| d.get(&PyKey::str_from(&method.0)).cloned());
            if let Some(f) = found {
                if !f.is_none() {
                    let args = _interp.collect_iterable(&params.0)?;
                    return call_pos(_interp, f, &args);
                }
                return Err(PyError::named(
                    "Exception",
                    format!("method \"{}\" is not supported", method.0),
                ));
            }
            let inst = _interp.get_attr(self_val.0, "instance")?;
            if !inst.is_none() {
                if let Ok(inst_disp) = _interp.get_attr(&inst, "_dispatch") {
                    return call_pos(
                        _interp,
                        inst_disp,
                        &[Value::string(method.0.as_ref()), params.0],
                    );
                }
                let dotted = get_attr_truthy(_interp, self_val.0, "allow_dotted_names")?;
                if let Ok(func) = resolve_dotted_attr_impl(_interp, &inst, &method.0, dotted)
                    && !func.is_none()
                {
                    let args = _interp.collect_iterable(&params.0)?;
                    return call_pos(_interp, func, &args);
                }
            }
            Err(PyError::named(
                "Exception",
                format!("method \"{}\" is not supported", method.0),
            ))
        }
    }

    class SimpleXMLRPCRequestHandler {
        constants {
            "rpc_paths" => Value::tuple(vec![
                Value::string("/"),
                Value::string("/RPC2"),
                Value::string("/pydoc.css"),
            ]),
            "encode_threshold" => Value::int(1400),
            "wbufsize" => Value::int(-1),
            "disable_nagle_algorithm" => Value::bool_(true),
        }

        fn accept_encodings(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let result = Value::dict(PyDict::default());
            let headers = _interp.get_attr(self_val.0, "headers")?;
            let ae_val = call_method(
                _interp,
                &headers,
                "get",
                &[Value::string("Accept-Encoding"), Value::string("")],
            )?;
            let ae_str = ae_val.as_str().unwrap_or_default().to_string();
            let aepattern = _interp.get_attr(self_val.0, "aepattern")?;
            for entry in ae_str.split(',') {
                let m = call_method(_interp, &aepattern, "match", &[Value::string(entry)])?;
                if _interp.truthy_value(&m)? {
                    let v_grp = call_method(_interp, &m, "group", &[Value::int(3)])?;
                    let q = if _interp.truthy_value(&v_grp)? {
                        call_pos(_interp, Value::builtin_function("float"), &[v_grp])?
                    } else {
                        Value::float(1.0)
                    };
                    let key = call_method(_interp, &m, "group", &[Value::int(1)])?;
                    _interp.dict_set_value(&result, key, q)?;
                }
            }
            Ok(result)
        }

        fn is_rpc_path_valid(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let rpc_paths = _interp.get_attr(self_val.0, "rpc_paths")?;
            if !_interp.truthy_value(&rpc_paths)? {
                return Ok(Value::bool_(true));
            }
            let req_path = _interp.get_attr(self_val.0, "path")?;
            _interp.eval_binary(req_path, BinaryOp::In, rpc_paths)
        }

        fn do_POST(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let valid = call_method(_interp, self_val.0, "is_rpc_path_valid", &[])?;
            if !_interp.truthy_value(&valid)? {
                return call_method(_interp, self_val.0, "report_404", &[]);
            }

            let dispatch_res: Result<Option<Value>> = (|| {
                let max_chunk_size: i64 = 10 * 1024 * 1024;
                let headers = _interp.get_attr(self_val.0, "headers")?;
                let cl_raw = _interp.eval_index(&headers, Value::string("content-length"))?;
                let mut size_remaining =
                    call_pos(_interp, Value::builtin_function("int"), &[cl_raw])?
                        .as_int()
                        .unwrap_or(0);
                let rfile = _interp.get_attr(self_val.0, "rfile")?;
                let mut chunks: Vec<u8> = Vec::new();
                while size_remaining > 0 {
                    let chunk_size = size_remaining.min(max_chunk_size);
                    let chunk = call_method(_interp, &rfile, "read", &[Value::int(chunk_size)])?;
                    let chunk_bytes = match chunk.kind() {
                        ValueKind::Bytes(b) => b.as_ref().clone(),
                        _ => Vec::new(),
                    };
                    if chunk_bytes.is_empty() {
                        break;
                    }
                    size_remaining -= chunk_bytes.len() as i64;
                    chunks.extend_from_slice(&chunk_bytes);
                }
                let data = call_method(
                    _interp,
                    self_val.0,
                    "decode_request_content",
                    &[Value::bytes(chunks)],
                )?;
                if data.is_none() {
                    return Ok(None);
                }
                let dispatch_method = _interp
                    .get_attr(self_val.0, "_dispatch")
                    .unwrap_or_else(|_| Value::none());
                let server = _interp.get_attr(self_val.0, "server")?;
                let path = _interp.get_attr(self_val.0, "path")?;
                let response = call_method(
                    _interp,
                    &server,
                    "_marshaled_dispatch",
                    &[data, dispatch_method, path],
                )?;
                Ok(Some(response))
            })();

            match dispatch_res {
                Err(err) => {
                    let exc = _interp.materialize_pyerror(err)?;
                    call_method(_interp, self_val.0, "send_response", &[Value::int(500)])?;
                    let server = _interp.get_attr(self_val.0, "server")?;
                    let send_tb = _interp
                        .get_attr(&server, "_send_traceback_header")
                        .ok()
                        .and_then(|v| _interp.truthy_value(&v).ok())
                        .unwrap_or(false);
                    if send_tb {
                        let exc_s = call_pos(_interp, Value::builtin_function("str"), &[exc])?;
                        call_method(
                            _interp,
                            self_val.0,
                            "send_header",
                            &[Value::string("X-exception"), exc_s],
                        )?;
                        let tb_mod = _interp.load_module("traceback")?;
                        let fmt_exc = _interp.get_attr(&tb_mod, "format_exc")?;
                        let trace = call_pos(_interp, fmt_exc, &[])?;
                        let trace_b = call_method(
                            _interp,
                            &trace,
                            "encode",
                            &[Value::string("ASCII"), Value::string("backslashreplace")],
                        )?;
                        let trace_ascii = call_pos(
                            _interp,
                            Value::builtin_function("str"),
                            &[trace_b, Value::string("ASCII")],
                        )?;
                        call_method(
                            _interp,
                            self_val.0,
                            "send_header",
                            &[Value::string("X-traceback"), trace_ascii],
                        )?;
                    }
                    call_method(
                        _interp,
                        self_val.0,
                        "send_header",
                        &[Value::string("Content-length"), Value::string("0")],
                    )?;
                    call_method(_interp, self_val.0, "end_headers", &[])?;
                }
                Ok(None) => {}
                Ok(Some(mut response)) => {
                    call_method(_interp, self_val.0, "send_response", &[Value::int(200)])?;
                    call_method(
                        _interp,
                        self_val.0,
                        "send_header",
                        &[Value::string("Content-type"), Value::string("text/xml")],
                    )?;
                    let threshold = _interp.get_attr(self_val.0, "encode_threshold")?;
                    if !threshold.is_none() {
                        let rlen = call_pos(
                            _interp,
                            Value::builtin_function("len"),
                            std::slice::from_ref(&response),
                        )?;
                        let exceeds = _interp.eval_binary(rlen, BinaryOp::Gt, threshold)?;
                        if _interp.truthy_value(&exceeds)? {
                            let encs = call_method(_interp, self_val.0, "accept_encodings", &[])?;
                            let q = call_method(
                                _interp,
                                &encs,
                                "get",
                                &[Value::string("gzip"), Value::int(0)],
                            )?;
                            if _interp.truthy_value(&q)? {
                                let gz_enc = xc_attr(_interp, "gzip_encode")?;
                                match call_pos(_interp, gz_enc, std::slice::from_ref(&response)) {
                                    Ok(compressed) => {
                                        response = compressed;
                                        call_method(
                                            _interp,
                                            self_val.0,
                                            "send_header",
                                            &[
                                                Value::string("Content-Encoding"),
                                                Value::string("gzip"),
                                            ],
                                        )?;
                                    }
                                    Err(err) => {
                                        let exc = _interp.materialize_pyerror(err)?;
                                        let builtins = _interp.load_module("builtins")?;
                                        let nie = _interp.get_attr(&builtins, "NotImplementedError")?;
                                        if !is_py_instance(_interp, &exc, &nie)? {
                                            return Err(PyError::raised(exc));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let final_len = call_pos(
                        _interp,
                        Value::builtin_function("len"),
                        std::slice::from_ref(&response),
                    )?;
                    let len_str = call_pos(_interp, Value::builtin_function("str"), &[final_len])?;
                    call_method(
                        _interp,
                        self_val.0,
                        "send_header",
                        &[Value::string("Content-length"), len_str],
                    )?;
                    call_method(_interp, self_val.0, "end_headers", &[])?;
                    let wfile = _interp.get_attr(self_val.0, "wfile")?;
                    call_method(_interp, &wfile, "write", &[response])?;
                }
            }
            Ok(Value::none())
        }

        fn decode_request_content(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let headers = _interp.get_attr(self_val.0, "headers")?;
            let enc_val = call_method(
                _interp,
                &headers,
                "get",
                &[Value::string("content-encoding"), Value::string("identity")],
            )?;
            let encoding = enc_val.as_str().unwrap_or("identity").to_ascii_lowercase();
            if encoding == "identity" {
                return Ok(data.0);
            }
            if encoding == "gzip" {
                let gz_dec = xc_attr(_interp, "gzip_decode")?;
                match call_pos(_interp, gz_dec, &[data.0]) {
                    Ok(decoded) => return Ok(decoded),
                    Err(err) => {
                        let exc = _interp.materialize_pyerror(err)?;
                        let builtins = _interp.load_module("builtins")?;
                        let nie = _interp.get_attr(&builtins, "NotImplementedError")?;
                        let ve = _interp.get_attr(&builtins, "ValueError")?;
                        if is_py_instance(_interp, &exc, &nie)? {
                            let enc_repr = render_value_repr(_interp, &Value::string(&encoding))?;
                            call_method(
                                _interp,
                                self_val.0,
                                "send_response",
                                &[
                                    Value::int(501),
                                    Value::string(format!("encoding {enc_repr} not supported")),
                                ],
                            )?;
                        } else if is_py_instance(_interp, &exc, &ve)? {
                            call_method(
                                _interp,
                                self_val.0,
                                "send_response",
                                &[
                                    Value::int(400),
                                    Value::string("error decoding gzip content"),
                                ],
                            )?;
                        } else {
                            return Err(PyError::raised(exc));
                        }
                    }
                }
            } else {
                let enc_repr = render_value_repr(_interp, &Value::string(&encoding))?;
                call_method(
                    _interp,
                    self_val.0,
                    "send_response",
                    &[
                        Value::int(501),
                        Value::string(format!("encoding {enc_repr} not supported")),
                    ],
                )?;
            }
            call_method(
                _interp,
                self_val.0,
                "send_header",
                &[Value::string("Content-length"), Value::string("0")],
            )?;
            call_method(_interp, self_val.0, "end_headers", &[])?;
            Ok(Value::none())
        }

        fn report_404(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let body = b"No such page".to_vec();
            call_method(_interp, self_val.0, "send_response", &[Value::int(404)])?;
            call_method(
                _interp,
                self_val.0,
                "send_header",
                &[Value::string("Content-type"), Value::string("text/plain")],
            )?;
            call_method(
                _interp,
                self_val.0,
                "send_header",
                &[
                    Value::string("Content-length"),
                    Value::string(body.len().to_string()),
                ],
            )?;
            call_method(_interp, self_val.0, "end_headers", &[])?;
            let wfile = _interp.get_attr(self_val.0, "wfile")?;
            call_method(_interp, &wfile, "write", &[Value::bytes(body)])?;
            Ok(Value::none())
        }

        fn log_request(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] code: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] size: OptValueRef<'_>,
        ) -> Result<Value> {
            let server = _interp.get_attr(self_val.0, "server")?;
            let log_reqs = _interp
                .get_attr(&server, "logRequests")
                .map(|v| _interp.truthy_value(&v).unwrap_or(false))
                .unwrap_or(false);
            if log_reqs {
                let http_srv_mod = _interp.load_module("http.server")?;
                let base_cls = _interp.get_attr(&http_srv_mod, "BaseHTTPRequestHandler")?;
                let base_log = _interp.get_attr(&base_cls, "log_request")?;
                let c = code
                    .as_value()
                    .cloned()
                    .unwrap_or_else(|| Value::string("-"));
                let s = size
                    .as_value()
                    .cloned()
                    .unwrap_or_else(|| Value::string("-"));
                call_pos(_interp, base_log, &[self_val.0.clone(), c, s])?;
            }
            Ok(Value::none())
        }
    }

    class SimpleXMLRPCServer {
        constants {
            "allow_reuse_address" => Value::bool_(true),
            "_send_traceback_header" => Value::bool_(false),
        }

        #[allow(clippy::too_many_arguments, non_snake_case)]
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            addr: PyValue,
            #[default(OptionalArg::Omitted)] requestHandler: OptValueRef<'_>,
            #[default(true.into())] logRequests: PyBool,
            #[default(false.into())] allow_none: PyBool,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(true.into())] bind_and_activate: PyBool,
            #[default(false.into())] use_builtin_types: PyBool,
        ) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "logRequests",
                Value::bool_(logRequests.0),
            )?;
            let disp_cls = xs_attr(_interp, "SimpleXMLRPCDispatcher")?;
            let disp_init = _interp.get_attr(&disp_cls, "__init__")?;
            let enc = encoding.as_value().cloned().unwrap_or_else(Value::none);
            call_pos(
                _interp,
                disp_init,
                &[
                    self_val.0.clone(),
                    Value::bool_(allow_none.0),
                    enc,
                    Value::bool_(use_builtin_types.0),
                ],
            )?;
            let handler_cls = match requestHandler.as_value() {
                Some(v) if !v.is_none() => v.clone(),
                _ => xs_attr(_interp, "SimpleXMLRPCRequestHandler")?,
            };
            let ss_mod = _interp.load_module("socketserver")?;
            let tcp_cls = _interp.get_attr(&ss_mod, "TCPServer")?;
            let tcp_init = _interp.get_attr(&tcp_cls, "__init__")?;
            call_pos(
                _interp,
                tcp_init,
                &[
                    self_val.0.clone(),
                    addr.0,
                    handler_cls,
                    Value::bool_(bind_and_activate.0),
                ],
            )?;
            Ok(Value::none())
        }
    }

    class MultiPathXMLRPCServer {
        #[allow(clippy::too_many_arguments, non_snake_case)]
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            addr: PyValue,
            #[default(OptionalArg::Omitted)] requestHandler: OptValueRef<'_>,
            #[default(true.into())] logRequests: PyBool,
            #[default(false.into())] allow_none: PyBool,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(true.into())] bind_and_activate: PyBool,
            #[default(false.into())] use_builtin_types: PyBool,
        ) -> Result<Value> {
            let handler_cls = match requestHandler.as_value() {
                Some(v) if !v.is_none() => v.clone(),
                _ => xs_attr(_interp, "SimpleXMLRPCRequestHandler")?,
            };
            let enc_opt = encoding.as_value().cloned();
            let enc_for_super = enc_opt.clone().unwrap_or_else(Value::none);
            let srv_cls = xs_attr(_interp, "SimpleXMLRPCServer")?;
            let srv_init = _interp.get_attr(&srv_cls, "__init__")?;
            call_pos(
                _interp,
                srv_init,
                &[
                    self_val.0.clone(),
                    addr.0,
                    handler_cls,
                    Value::bool_(logRequests.0),
                    Value::bool_(allow_none.0),
                    enc_for_super,
                    Value::bool_(bind_and_activate.0),
                    Value::bool_(use_builtin_types.0),
                ],
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "dispatchers",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "allow_none",
                Value::bool_(allow_none.0),
            )?;
            let enc_val = match enc_opt {
                Some(v) if _interp.truthy_value(&v)? => v,
                _ => Value::string("utf-8"),
            };
            _interp.assign_attr(self_val.0.clone(), "encoding", enc_val)?;
            Ok(Value::none())
        }

        fn add_dispatcher(
            #[positional_only] self_val: PyValueRef<'_>,
            path: PyValue,
            dispatcher: PyValue,
        ) -> Result<Value> {
            let dispatchers = _interp.get_attr(self_val.0, "dispatchers")?;
            _interp.dict_set_value(&dispatchers, path.0, dispatcher.0.clone())?;
            Ok(dispatcher.0)
        }

        fn get_dispatcher(
            #[positional_only] self_val: PyValueRef<'_>,
            path: PyValue,
        ) -> Result<Value> {
            let dispatchers = _interp.get_attr(self_val.0, "dispatchers")?;
            _interp.eval_index(&dispatchers, path.0)
        }

        fn _marshaled_dispatch(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
            #[default(OptionalArg::Omitted)] dispatch_method: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] path: OptValueRef<'_>,
        ) -> Result<Value> {
            let dm = dispatch_method.as_value().cloned().unwrap_or_else(Value::none);
            let p = path.as_value().cloned().unwrap_or_else(Value::none);
            let res: Result<Value> = (|| {
                let dispatchers = _interp.get_attr(self_val.0, "dispatchers")?;
                let disp = _interp.eval_index(&dispatchers, p.clone())?;
                call_method(_interp, &disp, "_marshaled_dispatch", &[data.0, dm, p])
            })();
            match res {
                Ok(resp) => Ok(resp),
                Err(err) => {
                    let exc = _interp.materialize_pyerror(err)?;
                    let full = format_exc_fault_string(_interp, &exc)?;
                    let fault_cls = xc_attr(_interp, "Fault")?;
                    let fault = call_pos(_interp, fault_cls, &[Value::int(1), Value::string(full)])?;
                    let dumps_fn = xc_attr(_interp, "dumps")?;
                    let encoding = _interp.get_attr(self_val.0, "encoding")?;
                    let allow_none = _interp.get_attr(self_val.0, "allow_none")?;
                    let xml_str = call_args(
                        _interp,
                        dumps_fn,
                        &[fault],
                        &[("encoding", encoding.clone()), ("allow_none", allow_none)],
                    )?;
                    call_method(
                        _interp,
                        &xml_str,
                        "encode",
                        &[encoding, Value::string("xmlcharrefreplace")],
                    )
                }
            }
        }
    }

    class CGIXMLRPCRequestHandler {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(false.into())] allow_none: PyBool,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(false.into())] use_builtin_types: PyBool,
        ) -> Result<Value> {
            let disp_cls = xs_attr(_interp, "SimpleXMLRPCDispatcher")?;
            let disp_init = _interp.get_attr(&disp_cls, "__init__")?;
            let enc = encoding.as_value().cloned().unwrap_or_else(Value::none);
            call_pos(
                _interp,
                disp_init,
                &[
                    self_val.0.clone(),
                    Value::bool_(allow_none.0),
                    enc,
                    Value::bool_(use_builtin_types.0),
                ],
            )?;
            Ok(Value::none())
        }

        fn handle_xmlrpc(
            #[positional_only] self_val: PyValueRef<'_>,
            request_text: PyValue,
        ) -> Result<Value> {
            let response = call_method(_interp, self_val.0, "_marshaled_dispatch", &[request_text.0])?;
            let rlen = call_pos(
                _interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&response),
            )?
            .as_int()
            .unwrap_or(0);
            cgi_write_response(
                _interp,
                &[
                    "Content-Type: text/xml".to_string(),
                    format!("Content-Length: {rlen}"),
                ],
                response,
            )?;
            Ok(Value::none())
        }

        fn handle_get(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            let code = 400i64;
            let http_srv_mod = _interp.load_module("http.server")?;
            let base_req_h = _interp.get_attr(&http_srv_mod, "BaseHTTPRequestHandler")?;
            let responses = _interp.get_attr(&base_req_h, "responses")?;
            let entry = _interp.eval_index(&responses, Value::int(code))?;
            let pair = _interp.collect_iterable(&entry)?;
            let message = pair[0].clone();
            let explain = pair[1].clone();

            let tmpl = _interp.get_attr(&http_srv_mod, "DEFAULT_ERROR_MESSAGE")?;
            let content_type = _interp.get_attr(&http_srv_mod, "DEFAULT_ERROR_CONTENT_TYPE")?;
            let mut mapping = PyDict::default();
            mapping.insert(PyKey::str_from("code"), Value::int(code));
            mapping.insert(PyKey::str_from("message"), message.clone());
            mapping.insert(PyKey::str_from("explain"), explain);
            let rendered = _interp.eval_binary(tmpl, BinaryOp::Mod, Value::dict(mapping))?;
            let response = call_method(_interp, &rendered, "encode", &[Value::string("utf-8")])?;
            let rlen = call_pos(
                _interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&response),
            )?
            .as_int()
            .unwrap_or(0);
            let msg_s = message.as_str().unwrap_or_default();
            let ct_s = content_type.as_str().unwrap_or("text/html;charset=utf-8");
            cgi_write_response(
                _interp,
                &[
                    format!("Status: {code} {msg_s}"),
                    format!("Content-Type: {ct_s}"),
                    format!("Content-Length: {rlen}"),
                ],
                response,
            )?;
            Ok(Value::none())
        }

        fn handle_request(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] request_text: OptValueRef<'_>,
        ) -> Result<Value> {
            let req_opt = request_text.as_value().filter(|v| !v.is_none());
            let os_mod = _interp.load_module("os")?;
            let environ = _interp.get_attr(&os_mod, "environ")?;
            if req_opt.is_none() {
                let req_method = call_method(
                    _interp,
                    &environ,
                    "get",
                    &[Value::string("REQUEST_METHOD"), Value::none()],
                )?;
                if req_method.as_str() == Some("GET") {
                    return call_method(_interp, self_val.0, "handle_get", &[]);
                }
            }
            let cl_raw = call_method(
                _interp,
                &environ,
                "get",
                &[Value::string("CONTENT_LENGTH"), Value::none()],
            )?;
            let length = match call_pos(_interp, Value::builtin_function("int"), &[cl_raw]) {
                Ok(v) => v.as_int().unwrap_or(-1),
                Err(_) => -1,
            };
            let req_data = match req_opt {
                Some(v) => v.clone(),
                None => {
                    let sys_mod = _interp.load_module("sys")?;
                    let stdin = _interp.get_attr(&sys_mod, "stdin")?;
                    call_method(_interp, &stdin, "read", &[Value::int(length)])?
                }
            };
            call_method(_interp, self_val.0, "handle_xmlrpc", &[req_data])?;
            Ok(Value::none())
        }
    }

    class ServerHTMLDoc {
        #[allow(clippy::too_many_arguments)]
        fn markup(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyStr<'_>,
            #[default(OptionalArg::Omitted)] escape: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] funcs: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] classes: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] methods: OptValueRef<'_>,
        ) -> Result<Value> {
            let esc_fn = match escape.as_value() {
                Some(v) if _interp.truthy_value(v)? => v.clone(),
                _ => _interp.get_attr(self_val.0, "escape")?,
            };
            let funcs_d = funcs
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::dict(PyDict::default()));
            let classes_d = classes
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::dict(PyDict::default()));
            let methods_d = methods
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::dict(PyDict::default()));

            let re_mod = _interp.load_module("re")?;
            let compile_fn = _interp.get_attr(&re_mod, "compile")?;
            let pattern = call_pos(_interp, compile_fn, &[Value::string(MARKUP_PATTERN_SRC)])?;

            let text_s = text.0.as_ref();
            let mut results: Vec<String> = Vec::new();
            let mut here: usize = 0;

            loop {
                let m = call_method(
                    _interp,
                    &pattern,
                    "search",
                    &[Value::string(text_s), Value::int(here as i64)],
                )?;
                if !_interp.truthy_value(&m)? {
                    break;
                }
                let span = call_method(_interp, &m, "span", &[])?;
                let span_items = _interp.collect_iterable(&span)?;
                let start = span_items[0].as_int().unwrap_or(0).max(0) as usize;
                let end = span_items[1].as_int().unwrap_or(0).max(0) as usize;

                let before = slice_py_str(text_s, here, Some(start));
                let esc_before = call_pos(_interp, esc_fn.clone(), &[Value::string(before)])?;
                results.push(esc_before.as_str().unwrap_or_default().to_string());

                let groups = call_method(_interp, &m, "groups", &[])?;
                let g = _interp.collect_iterable(&groups)?;
                let all = &g[0];
                let scheme = &g[1];
                let rfc = &g[2];
                let pep = &g[3];
                let selfdot = &g[4];
                let name = &g[5];

                if _interp.truthy_value(scheme)? {
                    let esc_all = call_pos(_interp, esc_fn.clone(), std::slice::from_ref(all))?;
                    let url = esc_all
                        .as_str()
                        .unwrap_or_default()
                        .replace('"', "&quot;");
                    results.push(format!("<a href=\"{url}\">{url}</a>"));
                } else if _interp.truthy_value(rfc)? {
                    let rfc_num = call_pos(_interp, Value::builtin_function("int"), std::slice::from_ref(rfc))?
                        .as_int()
                        .unwrap_or(0);
                    let url = format!("https://www.rfc-editor.org/rfc/rfc{rfc_num}.txt");
                    let esc_all = call_pos(_interp, esc_fn.clone(), std::slice::from_ref(all))?;
                    results.push(format!(
                        "<a href=\"{url}\">{}</a>",
                        esc_all.as_str().unwrap_or_default()
                    ));
                } else if _interp.truthy_value(pep)? {
                    let pep_num = call_pos(_interp, Value::builtin_function("int"), std::slice::from_ref(pep))?
                        .as_int()
                        .unwrap_or(0);
                    let url = format!("https://peps.python.org/pep-{pep_num:04}/");
                    let esc_all = call_pos(_interp, esc_fn.clone(), std::slice::from_ref(all))?;
                    results.push(format!(
                        "<a href=\"{url}\">{}</a>",
                        esc_all.as_str().unwrap_or_default()
                    ));
                } else if slice_py_str(text_s, end, Some(end + 1)) == "(" {
                    let link = call_method(
                        _interp,
                        self_val.0,
                        "namelink",
                        &[
                            name.clone(),
                            methods_d.clone(),
                            funcs_d.clone(),
                            classes_d.clone(),
                        ],
                    )?;
                    results.push(link.as_str().unwrap_or_default().to_string());
                } else if _interp.truthy_value(selfdot)? {
                    results.push(format!(
                        "self.<strong>{}</strong>",
                        name.as_str().unwrap_or_default()
                    ));
                } else {
                    let link = call_method(
                        _interp,
                        self_val.0,
                        "namelink",
                        &[name.clone(), classes_d.clone()],
                    )?;
                    results.push(link.as_str().unwrap_or_default().to_string());
                }
                here = end;
            }
            let tail = slice_py_str(text_s, here, None);
            let esc_tail = call_pos(_interp, esc_fn, &[Value::string(tail)])?;
            results.push(esc_tail.as_str().unwrap_or_default().to_string());
            Ok(Value::string(results.concat()))
        }

        #[allow(clippy::too_many_arguments)]
        fn docroutine(
            #[positional_only] self_val: PyValueRef<'_>,
            object: PyValue,
            name: PyStr<'_>,
            #[default(OptionalArg::Omitted)] _mod: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] funcs: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] classes: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] methods: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] cl: OptValueRef<'_>,
        ) -> Result<Value> {
            let cl_prefix = match cl.as_value() {
                Some(v) if _interp.truthy_value(v)? => _interp
                    .get_attr(v, "__name__")?
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                _ => String::new(),
            };
            let anchor = format!("{cl_prefix}-{}", name.0);
            let esc_anchor = call_method(_interp, self_val.0, "escape", &[Value::string(anchor)])?;
            let esc_name = call_method(
                _interp,
                self_val.0,
                "escape",
                &[Value::string(name.0.as_ref())],
            )?;
            let title = format!(
                "<a name=\"{}\"><strong>{}</strong></a>",
                esc_anchor.as_str().unwrap_or_default(),
                esc_name.as_str().unwrap_or_default()
            );

            let is_call = call_pos(
                _interp,
                Value::builtin_function("callable"),
                std::slice::from_ref(&object.0),
            )?;
            let mut argspec = if _interp.truthy_value(&is_call)? {
                let inspect_mod = _interp.load_module("inspect")?;
                let sig_fn = _interp.get_attr(&inspect_mod, "signature")?;
                match call_pos(_interp, sig_fn, std::slice::from_ref(&object.0)) {
                    Ok(sig) => {
                        let sig_s = call_pos(_interp, Value::builtin_function("str"), &[sig])?;
                        sig_s.as_str().unwrap_or("(...)").to_string()
                    }
                    Err(_) => {
                        let fname = _interp
                            .get_attr(&object.0, "__name__")
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_string));
                        match fname.as_deref() {
                            Some("system_listMethods") => "()".to_string(),
                            Some("system_methodSignature" | "system_methodHelp") => {
                                "(method_name)".to_string()
                            }
                            Some("system_multicall") => "(call_list)".to_string(),
                            _ => "(...)".to_string(),
                        }
                    }
                }
            } else {
                "(...)".to_string()
            };

            let docstring = if matches!(object.0.kind(), ValueKind::Tuple(_)) {
                let parts = _interp.collect_iterable(&object.0)?;
                if let Some(a0) = parts.first()
                    && _interp.truthy_value(a0)?
                {
                    argspec = a0.as_str().unwrap_or(&argspec).to_string();
                }
                if let Some(d1) = parts.get(1)
                    && _interp.truthy_value(d1)?
                {
                    d1.as_str().unwrap_or_default().to_string()
                } else {
                    String::new()
                }
            } else {
                let pydoc_mod = _interp.load_module("pydoc")?;
                let getdoc_fn = _interp.get_attr(&pydoc_mod, "getdoc")?;
                let d = call_pos(_interp, getdoc_fn, &[object.0])?;
                d.as_str().unwrap_or_default().to_string()
            };

            let decl = format!("{title}{argspec}");
            let preformat = _interp.get_attr(self_val.0, "preformat")?;
            let funcs_d = funcs
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::dict(PyDict::default()));
            let classes_d = classes
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::dict(PyDict::default()));
            let methods_d = methods
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::dict(PyDict::default()));
            let doc_val = call_method(
                _interp,
                self_val.0,
                "markup",
                &[
                    Value::string(docstring),
                    preformat,
                    funcs_d,
                    classes_d,
                    methods_d,
                ],
            )?;
            let doc_s = doc_val.as_str().unwrap_or_default();
            let doc_html = if doc_s.is_empty() {
                String::new()
            } else {
                format!("<dd><tt>{doc_s}</tt></dd>")
            };
            Ok(Value::string(format!("<dl><dt>{decl}</dt>{doc_html}</dl>\n")))
        }

        fn docserver(
            #[positional_only] self_val: PyValueRef<'_>,
            server_name: PyStr<'_>,
            package_documentation: PyStr<'_>,
            methods: PyValue,
        ) -> Result<Value> {
            let fdict = Value::dict(PyDict::default());
            let items_view = call_method(_interp, &methods.0, "items", &[])?;
            let mut method_pairs: Vec<(String, Value)> = Vec::new();
            for pair in _interp.collect_iterable(&items_view)? {
                let kv = _interp.collect_iterable(&pair)?;
                let k_str = kv[0].as_str().unwrap_or_default().to_string();
                let anchor = Value::string(format!("#-{k_str}"));
                _interp.dict_set_value(&fdict, kv[0].clone(), anchor.clone())?;
                let _ = _interp.dict_set_value(&fdict, kv[1].clone(), anchor);
                method_pairs.push((k_str, kv[1].clone()));
            }
            method_pairs.sort_by(|a, b| a.0.cmp(&b.0));

            let esc_name = call_method(
                _interp,
                self_val.0,
                "escape",
                &[Value::string(server_name.0.as_ref())],
            )?;
            let head = format!(
                "<big><big><strong>{}</strong></big></big>",
                esc_name.as_str().unwrap_or_default()
            );
            let heading = call_method(_interp, self_val.0, "heading", &[Value::string(head)])?;
            let mut result = heading.as_str().unwrap_or_default().to_string();

            let preformat = _interp.get_attr(self_val.0, "preformat")?;
            let doc_val = call_method(
                _interp,
                self_val.0,
                "markup",
                &[
                    Value::string(package_documentation.0.as_ref()),
                    preformat,
                    fdict.clone(),
                ],
            )?;
            let doc_s = doc_val.as_str().unwrap_or_default();
            let doc_tt = if doc_s.is_empty() {
                String::new()
            } else {
                format!("<tt>{doc_s}</tt>")
            };
            result.push_str(&format!("<p>{doc_tt}</p>\n"));

            let mut contents = String::new();
            for (k, v) in method_pairs {
                let routine = call_method_args(
                    _interp,
                    self_val.0,
                    "docroutine",
                    &[v, Value::string(k)],
                    &[("funcs", fdict.clone())],
                )?;
                contents.push_str(routine.as_str().unwrap_or_default());
            }
            let section = call_method(
                _interp,
                self_val.0,
                "bigsection",
                &[
                    Value::string("Methods"),
                    Value::string("functions"),
                    Value::string(contents),
                ],
            )?;
            result.push_str(section.as_str().unwrap_or_default());
            Ok(Value::string(result))
        }

        fn page(
            #[positional_only] _self: PyValueRef<'_>,
            title: PyStr<'_>,
            contents: PyStr<'_>,
        ) -> Result<Value> {
            let css_link = "<link rel=\"stylesheet\" type=\"text/css\" href=\"/pydoc.css\">";
            Ok(Value::string(format!(
                "<!DOCTYPE>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>Python: {}</title>\n{css_link}</head><body>{}</body></html>",
                title.0, contents.0
            )))
        }
    }

    class XMLRPCDocGenerator {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "server_name",
                Value::string("XML-RPC Server Documentation"),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "server_documentation",
                Value::string("This server exports the following methods through the XML-RPC protocol."),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "server_title",
                Value::string("XML-RPC Server Documentation"),
            )?;
            Ok(Value::none())
        }

        fn set_server_title(
            #[positional_only] self_val: PyValueRef<'_>,
            server_title: PyStr<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "server_title",
                Value::string(server_title.0.as_ref()),
            )?;
            Ok(Value::none())
        }

        fn set_server_name(
            #[positional_only] self_val: PyValueRef<'_>,
            server_name: PyStr<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "server_name",
                Value::string(server_name.0.as_ref()),
            )?;
            Ok(Value::none())
        }

        fn set_server_documentation(
            #[positional_only] self_val: PyValueRef<'_>,
            server_documentation: PyStr<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "server_documentation",
                Value::string(server_documentation.0.as_ref()),
            )?;
            Ok(Value::none())
        }

        fn generate_html_documentation(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let methods_dict = Value::dict(PyDict::default());
            let methods_list = call_method(_interp, self_val.0, "system_listMethods", &[])?;
            let funcs = _interp.get_attr(self_val.0, "funcs")?;
            let inst = _interp.get_attr(self_val.0, "instance")?;

            for m_val in _interp.collect_iterable(&methods_list)? {
                let mname = m_val.as_str().unwrap_or_default().to_string();
                let in_funcs = _interp.eval_binary(
                    Value::string(&mname),
                    BinaryOp::In,
                    funcs.clone(),
                )?;
                let method = if _interp.truthy_value(&in_funcs)? {
                    _interp.eval_index(&funcs, Value::string(&mname))?
                } else if !inst.is_none() {
                    let arg0 = if let Ok(gma) = _interp.get_attr(&inst, "_get_method_argstring") {
                        call_pos(_interp, gma, &[Value::string(&mname)])?
                    } else {
                        Value::none()
                    };
                    let doc1 = if let Ok(mh) = _interp.get_attr(&inst, "_methodHelp") {
                        call_pos(_interp, mh, &[Value::string(&mname)])?
                    } else {
                        Value::none()
                    };
                    let method_info = Value::tuple(vec![arg0.clone(), doc1.clone()]);
                    if !arg0.is_none() || !doc1.is_none() {
                        method_info
                    } else if _interp.get_attr(&inst, "_dispatch").is_err() {
                        resolve_dotted_attr_impl(_interp, &inst, &mname, true)
                            .unwrap_or(method_info)
                    } else {
                        method_info
                    }
                } else {
                    return Err(PyError::named(
                        "AssertionError",
                        "Could not find method in self.functions and no instance installed",
                    ));
                };
                _interp.dict_set_value(&methods_dict, Value::string(&mname), method)?;
            }

            let shd_cls = xs_attr(_interp, "ServerHTMLDoc")?;
            let documenter = call_pos(_interp, shd_cls, &[])?;
            let server_name = _interp.get_attr(self_val.0, "server_name")?;
            let server_doc = _interp.get_attr(self_val.0, "server_documentation")?;
            let documentation = call_method(
                _interp,
                &documenter,
                "docserver",
                &[server_name, server_doc, methods_dict],
            )?;
            let server_title = _interp.get_attr(self_val.0, "server_title")?;
            let html_mod = _interp.load_module("html")?;
            let html_escape_fn = _interp.get_attr(&html_mod, "escape")?;
            let esc_title = call_pos(_interp, html_escape_fn, &[server_title])?;
            call_method(_interp, &documenter, "page", &[esc_title, documentation])
        }
    }

    class DocXMLRPCRequestHandler {
        fn _get_css(
            #[positional_only] _self: PyValueRef<'_>,
            _url: PyValue,
        ) -> Result<Value> {
            Ok(Value::bytes(PYDOC_CSS.to_vec()))
        }

        fn do_GET(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let valid = call_method(_interp, self_val.0, "is_rpc_path_valid", &[])?;
            if !_interp.truthy_value(&valid)? {
                return call_method(_interp, self_val.0, "report_404", &[]);
            }
            let path = _interp.get_attr(self_val.0, "path")?;
            let path_s = path.as_str().unwrap_or_default();
            let (content_type, response) = if path_s.ends_with(".css") {
                let css = call_method(_interp, self_val.0, "_get_css", &[path])?;
                ("text/css", css)
            } else {
                let server = _interp.get_attr(self_val.0, "server")?;
                let doc_html = call_method(_interp, &server, "generate_html_documentation", &[])?;
                let encoded =
                    call_method(_interp, &doc_html, "encode", &[Value::string("utf-8")])?;
                ("text/html", encoded)
            };
            let rlen = call_pos(
                _interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&response),
            )?;
            let len_str = call_pos(_interp, Value::builtin_function("str"), &[rlen])?;
            call_method(_interp, self_val.0, "send_response", &[Value::int(200)])?;
            call_method(
                _interp,
                self_val.0,
                "send_header",
                &[
                    Value::string("Content-Type"),
                    Value::string(format!("{content_type}; charset=UTF-8")),
                ],
            )?;
            call_method(
                _interp,
                self_val.0,
                "send_header",
                &[Value::string("Content-length"), len_str],
            )?;
            call_method(_interp, self_val.0, "end_headers", &[])?;
            let wfile = _interp.get_attr(self_val.0, "wfile")?;
            call_method(_interp, &wfile, "write", &[response])?;
            Ok(Value::none())
        }
    }

    class DocXMLRPCServer {
        #[allow(clippy::too_many_arguments, non_snake_case)]
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            addr: PyValue,
            #[default(OptionalArg::Omitted)] requestHandler: OptValueRef<'_>,
            #[default(true.into())] logRequests: PyBool,
            #[default(false.into())] allow_none: PyBool,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(true.into())] bind_and_activate: PyBool,
            #[default(false.into())] use_builtin_types: PyBool,
        ) -> Result<Value> {
            let handler_cls = match requestHandler.as_value() {
                Some(v) if !v.is_none() => v.clone(),
                _ => xs_attr(_interp, "DocXMLRPCRequestHandler")?,
            };
            let srv_cls = xs_attr(_interp, "SimpleXMLRPCServer")?;
            let srv_init = _interp.get_attr(&srv_cls, "__init__")?;
            let enc = encoding.as_value().cloned().unwrap_or_else(Value::none);
            call_pos(
                _interp,
                srv_init,
                &[
                    self_val.0.clone(),
                    addr.0,
                    handler_cls,
                    Value::bool_(logRequests.0),
                    Value::bool_(allow_none.0),
                    enc,
                    Value::bool_(bind_and_activate.0),
                    Value::bool_(use_builtin_types.0),
                ],
            )?;
            let dg_cls = xs_attr(_interp, "XMLRPCDocGenerator")?;
            let dg_init = _interp.get_attr(&dg_cls, "__init__")?;
            call_pos(_interp, dg_init, std::slice::from_ref(self_val.0))?;
            Ok(Value::none())
        }
    }

    class DocCGIXMLRPCRequestHandler {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cgi_cls = xs_attr(_interp, "CGIXMLRPCRequestHandler")?;
            let cgi_init = _interp.get_attr(&cgi_cls, "__init__")?;
            call_pos(_interp, cgi_init, std::slice::from_ref(self_val.0))?;
            let dg_cls = xs_attr(_interp, "XMLRPCDocGenerator")?;
            let dg_init = _interp.get_attr(&dg_cls, "__init__")?;
            call_pos(_interp, dg_init, std::slice::from_ref(self_val.0))?;
            Ok(Value::none())
        }

        fn handle_get(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let doc_html = call_method(_interp, self_val.0, "generate_html_documentation", &[])?;
            let response = call_method(_interp, &doc_html, "encode", &[Value::string("utf-8")])?;
            let rlen = call_pos(
                _interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&response),
            )?
            .as_int()
            .unwrap_or(0);
            cgi_write_response(
                _interp,
                &[
                    "Content-Type: text/html".to_string(),
                    format!("Content-Length: {rlen}"),
                ],
                response,
            )?;
            Ok(Value::none())
        }
    }
}
