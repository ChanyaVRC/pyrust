// `importlib.resources._common` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/resources/_common.py` (issue #3975).
//
// Re-exports exact `files` and `as_file` from `importlib.resources`, `wrap_spec`
// from `importlib.resources._adapters`, `ResourceReader` and `Traversable` from
// `importlib.resources.abc`, plus `Package`, `Anchor`, `resolve`, `from_package`,
// `get_resource_reader`, `package_to_anchor`, `_is_present_dir`, `_tempfile`,
// `_temp_file`, `_temp_dir`, `_temp_path`, `_write_contents`, and `_infer_caller`.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, primitive_class_by_name};
use crate::value::{PyModule, Value};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn infer_caller_impl(interp: &mut Interpreter) -> Result<Value> {
    let sys_mod = interp.load_module("sys")?;
    let getframe = interp.get_attr(&sys_mod, "_getframe")?;
    call_pos(interp, getframe, &[Value::int(1)])
}

fn write_contents_impl(interp: &mut Interpreter, target: Value, source: Value) -> Result<Value> {
    let src_name = interp.get_attr(&source, "name")?;
    let jp = interp.get_attr(&target, "joinpath")?;
    let child = call_pos(interp, jp, &[src_name])?;
    let is_dir_fn = interp.get_attr(&source, "is_dir")?;
    let is_dir_v = call_pos(interp, is_dir_fn, &[])?;
    let is_dir = interp.truthy_value(&is_dir_v)?;
    if is_dir {
        let mkdir_fn = interp.get_attr(&child, "mkdir")?;
        call_pos(interp, mkdir_fn, &[])?;
        let iterdir_fn = interp.get_attr(&source, "iterdir")?;
        let iterdir_v = call_pos(interp, iterdir_fn, &[])?;
        let items = interp.collect_iterable(&iterdir_v)?;
        for item in items {
            write_contents_impl(interp, child.clone(), item)?;
        }
    } else {
        let rb_fn = interp.get_attr(&source, "read_bytes")?;
        let data = call_pos(interp, rb_fn, &[])?;
        let wb_fn = interp.get_attr(&child, "write_bytes")?;
        call_pos(interp, wb_fn, &[data])?;
    }
    Ok(child)
}

fn tempfile_impl(
    interp: &mut Interpreter,
    reader: Value,
    suffix: &str,
    os_remove: Option<Value>,
) -> Result<Value> {
    let _ = interp.load_module("importlib.resources._common")?;
    let rm = match os_remove {
        Some(v) => v,
        None => {
            let os_mod = interp.load_module("os")?;
            interp.get_attr(&os_mod, "remove")?
        }
    };
    let cls = TEMPFILE_CTX_CLS
        .with(|s| s.borrow().clone())
        .ok_or_else(|| {
            PyError::runtime("importlib.resources._common not initialized".to_string())
        })?;
    call_pos(interp, cls, &[reader, Value::string(suffix), rm])
}

struct PackageToAnchorState {
    func: Value,
}

struct TempfileCtxState {
    reader: Value,
    suffix: String,
    os_remove: Value,
    raw_path: Option<String>,
}

struct TempDirCtxState {
    source: Value,
    temp_dir: Option<Value>,
}

pyrust_core::gil_local! {
    static PKG_TO_ANCHOR_CLS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static TEMPFILE_CTX_CLS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static TEMPDIR_CTX_CLS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let os_mod = interp.load_module("os")?;
    let pathlib_mod = interp.load_module("pathlib")?;
    let tempfile_mod = interp.load_module("tempfile")?;
    let functools_mod = interp.load_module("functools")?;
    let contextlib_mod = interp.load_module("contextlib")?;
    let types_mod = interp.load_module("types")?;
    let importlib_mod = interp.load_module("importlib")?;
    let inspect_mod = interp.load_module("inspect")?;
    let warnings_mod = interp.load_module("warnings")?;
    let itertools_mod = interp.load_module("itertools")?;

    let typing_mod = interp.load_module("typing")?;
    let union_val = interp.get_attr(&typing_mod, "Union")?;
    let optional_val = interp.get_attr(&typing_mod, "Optional")?;
    let cast_fn = interp.get_attr(&typing_mod, "cast")?;

    let res_abc = interp.load_module("importlib.resources.abc")?;
    let resource_reader = interp.get_attr(&res_abc, "ResourceReader")?;
    let traversable = interp.get_attr(&res_abc, "Traversable")?;

    let adapters_mod = interp.load_module("importlib.resources._adapters")?;
    let wrap_spec = interp.get_attr(&adapters_mod, "wrap_spec")?;

    let res_mod = interp.load_module("importlib.resources")?;
    let files_fn = interp.get_attr(&res_mod, "files")?;
    let as_file_fn = interp.get_attr(&res_mod, "as_file")?;

    let module_type = interp.get_attr(&types_mod, "ModuleType")?;
    let str_cls = primitive_class_by_name("str")
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function("str"));
    let op_mod = interp.load_module("operator")?;
    let getitem = interp.get_attr(&op_mod, "getitem")?;
    let package_type = call_pos(
        interp,
        getitem,
        &[union_val.clone(), Value::tuple(vec![module_type, str_cls])],
    )?;

    let mut m = module.borrow_mut();
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("pathlib".to_string(), pathlib_mod);
    m.insert_attr("tempfile".to_string(), tempfile_mod);
    m.insert_attr("functools".to_string(), functools_mod);
    m.insert_attr("contextlib".to_string(), contextlib_mod);
    m.insert_attr("types".to_string(), types_mod);
    m.insert_attr("importlib".to_string(), importlib_mod);
    m.insert_attr("inspect".to_string(), inspect_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr("itertools".to_string(), itertools_mod);
    m.insert_attr("Union".to_string(), union_val);
    m.insert_attr("Optional".to_string(), optional_val);
    m.insert_attr("cast".to_string(), cast_fn);
    m.insert_attr("ResourceReader".to_string(), resource_reader);
    m.insert_attr("Traversable".to_string(), traversable);
    m.insert_attr("wrap_spec".to_string(), wrap_spec);
    m.insert_attr("Package".to_string(), package_type.clone());
    m.insert_attr("Anchor".to_string(), package_type);
    m.insert_attr("files".to_string(), files_fn);
    m.insert_attr("as_file".to_string(), as_file_fn);

    let pta = m.attrs.shift_remove("_PackageToAnchorWrapper");
    let tf = m.attrs.shift_remove("_TempfileCtx");
    let td = m.attrs.shift_remove("_TempDirCtx");
    PKG_TO_ANCHOR_CLS.with(|s| *s.borrow_mut() = pta);
    TEMPFILE_CTX_CLS.with(|s| *s.borrow_mut() = tf);
    TEMPDIR_CTX_CLS.with(|s| *s.borrow_mut() = td);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.resources"),
    }

    #[native_state(PackageToAnchorState)]
    class _PackageToAnchorWrapper {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, func: PyValue) -> Result<Value> {
            set_state(self_val.0, PackageToAnchorState { func: func.0.clone() })?;
            if let Ok(n) = _interp.get_attr(&func.0, "__name__") {
                let _ = _interp.assign_attr(self_val.0.clone(), "__name__", n);
            }
            _interp.assign_attr(self_val.0.clone(), "__wrapped__", func.0)?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] anchor: OptValueRef<'_>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let mut kwargs = kwargs;
            let func = with_state(self_val.0, |st| Ok(st.func.clone()))?;
            if let Some(pkg) = kwargs.shift_remove("package") {
                if let Some(anc) = anchor.as_value() {
                    return call_pos(_interp, func, &[anc.clone(), pkg]);
                }
                let warnings_mod = _interp.load_module("warnings")?;
                let warn_fn = _interp.get_attr(&warnings_mod, "warn")?;
                let dep = crate::interpreter::lookup_exc_class("DeprecationWarning")
                    .map(Value::py_class)
                    .unwrap_or_else(Value::none);
                let _ = _interp.call_function_expanded(
                    warn_fn,
                    &[
                        ExpandedCallArg {
                            name: None,
                            value: Value::string("First parameter to files is renamed to 'anchor'"),
                        },
                        ExpandedCallArg { name: None, value: dep },
                        ExpandedCallArg {
                            name: Some("stacklevel".to_string()),
                            value: Value::int(2),
                        },
                    ],
                );
                return call_pos(_interp, func, &[pkg]);
            }
            match anchor.as_value() {
                Some(anc) => call_pos(_interp, func, std::slice::from_ref(anc)),
                None => call_pos(_interp, func, &[]),
            }
        }
    }

    #[native_state(TempfileCtxState)]
    class _TempfileCtx {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            reader: PyValue,
            suffix: PyStr<'_>,
            os_remove: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                TempfileCtxState {
                    reader: reader.0,
                    suffix: suffix.0.into_owned(),
                    os_remove: os_remove.0,
                    raw_path: None,
                },
            )?;
            Ok(Value::none())
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (reader, suffix) = with_state(self_val.0, |st| {
                Ok((st.reader.clone(), st.suffix.clone()))
            })?;
            let tempfile_mod = _interp.load_module("tempfile")?;
            let mkstemp = _interp.get_attr(&tempfile_mod, "mkstemp")?;
            let pair = _interp.call_function_expanded(
                mkstemp,
                &[ExpandedCallArg {
                    name: Some("suffix".to_string()),
                    value: Value::string(&suffix),
                }],
            )?;
            let elems = _interp.collect_iterable(&pair)?;
            let fd = elems[0].clone();
            let raw_path = elems[1].as_str().unwrap_or_default().to_string();
            let os_mod = _interp.load_module("os")?;
            let os_write = _interp.get_attr(&os_mod, "write")?;
            let os_close = _interp.get_attr(&os_mod, "close")?;
            let data_res = call_pos(_interp, reader, &[]);
            let write_res = match data_res {
                Ok(data) => call_pos(_interp, os_write, &[fd.clone(), data]),
                Err(e) => Err(e),
            };
            let _ = call_pos(_interp, os_close, &[fd]);
            write_res?;
            with_state_mut(self_val.0, |st| {
                st.raw_path = Some(raw_path.clone());
                Ok(())
            })?;
            let pathlib_mod = _interp.load_module("pathlib")?;
            let path_cls = _interp.get_attr(&pathlib_mod, "Path")?;
            call_pos(_interp, path_cls, &[Value::string(&raw_path)])
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            _et: PyValue,
            _ev: PyValue,
            _tb: PyValue,
        ) -> Result<Value> {
            let (raw_path, os_remove) = with_state_mut(self_val.0, |st| {
                Ok((st.raw_path.take(), st.os_remove.clone()))
            })?;
            if let Some(p) = raw_path {
                let _ = call_pos(_interp, os_remove, &[Value::string(&p)]);
            }
            Ok(Value::bool_(false))
        }
    }

    #[native_state(TempDirCtxState)]
    class _TempDirCtx {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, source: PyValue) -> Result<Value> {
            set_state(
                self_val.0,
                TempDirCtxState {
                    source: source.0,
                    temp_dir: None,
                },
            )?;
            Ok(Value::none())
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let source = with_state(self_val.0, |st| Ok(st.source.clone()))?;
            let tempfile_mod = _interp.load_module("tempfile")?;
            let td_cls = _interp.get_attr(&tempfile_mod, "TemporaryDirectory")?;
            let td = call_pos(_interp, td_cls, &[])?;
            let enter_fn = _interp.get_attr(&td, "__enter__")?;
            let dir_str = call_pos(_interp, enter_fn, &[])?;
            with_state_mut(self_val.0, |st| {
                st.temp_dir = Some(td);
                Ok(())
            })?;
            let pathlib_mod = _interp.load_module("pathlib")?;
            let path_cls = _interp.get_attr(&pathlib_mod, "Path")?;
            let target = call_pos(_interp, path_cls, &[dir_str])?;
            write_contents_impl(_interp, target, source)
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            et: PyValue,
            ev: PyValue,
            tb: PyValue,
        ) -> Result<Value> {
            let td = with_state_mut(self_val.0, |st| Ok(st.temp_dir.take()))?;
            if let Some(td_obj) = td
                && let Ok(exit_fn) = _interp.get_attr(&td_obj, "__exit__")
            {
                let _ = call_pos(_interp, exit_fn, &[et.0, ev.0, tb.0]);
            }
            Ok(Value::bool_(false))
        }
    }

    fn package_to_anchor(func: PyValue) -> Result<Value> {
        let _ = _interp.load_module("importlib.resources._common")?;
        let cls = PKG_TO_ANCHOR_CLS
            .with(|s| s.borrow().clone())
            .ok_or_else(|| PyError::runtime("importlib.resources._common not initialized".to_string()))?;
        call_pos(_interp, cls, &[func.0])
    }

    fn get_resource_reader(package: PyValue) -> Result<Value> {
        let spec = _interp.get_attr(&package.0, "__spec__")?;
        let loader = _interp.get_attr(&spec, "loader")?;
        let Ok(get_rr) = _interp.get_attr(&loader, "get_resource_reader") else {
            return Ok(Value::none());
        };
        let name = _interp.get_attr(&spec, "name")?;
        call_pos(_interp, get_rr, &[name])
    }

    fn _infer_caller() -> Result<Value> {
        infer_caller_impl(_interp)
    }

    fn resolve(cand: PyValue) -> Result<Value> {
        if cand.0.is_none() {
            let frame = infer_caller_impl(_interp)?;
            let globals = _interp.get_attr(&frame, "f_globals")?;
            let get_fn = _interp.get_attr(&globals, "get")?;
            let name = call_pos(_interp, get_fn, &[Value::string("__name__")])?;
            let mod_name = name.as_str().unwrap_or("__main__");
            return _interp.load_module(mod_name);
        }
        if let Some(s) = cand.0.as_str() {
            return _interp.load_module(s);
        }
        Ok(cand.0)
    }

    fn from_package(package: PyValue) -> Result<Value> {
        let res_mod = _interp.load_module("importlib.resources")?;
        let files_fn = _interp.get_attr(&res_mod, "files")?;
        call_pos(_interp, files_fn, &[package.0])
    }

    fn _tempfile(
        reader: PyValue,
        #[default("".into())] suffix: PyStr<'_>,
        #[default(OptionalArg::Omitted)] _os_remove: OptValueRef<'_>,
    ) -> Result<Value> {
        tempfile_impl(_interp, reader.0, &suffix.0, _os_remove.as_value().cloned())
    }

    fn _temp_file(path: PyValue) -> Result<Value> {
        let read_bytes = _interp.get_attr(&path.0, "read_bytes")?;
        let name = _interp.get_attr(&path.0, "name")?;
        let suffix = name.as_str().unwrap_or_default().to_string();
        tempfile_impl(_interp, read_bytes, &suffix, None)
    }

    fn _is_present_dir(path: PyValue) -> Result<Value> {
        let is_dir_fn = _interp.get_attr(&path.0, "is_dir")?;
        match call_pos(_interp, is_dir_fn, &[]) {
            Ok(v) => Ok(Value::bool_(_interp.truthy_value(&v)?)),
            Err(_) => Ok(Value::bool_(false)),
        }
    }

    fn _temp_path(dir: PyValue) -> Result<Value> {
        Ok(dir.0)
    }

    fn _temp_dir(path: PyValue) -> Result<Value> {
        let _ = _interp.load_module("importlib.resources._common")?;
        let cls = TEMPDIR_CTX_CLS
            .with(|s| s.borrow().clone())
            .ok_or_else(|| PyError::runtime("importlib.resources._common not initialized".to_string()))?;
        call_pos(_interp, cls, &[path.0])
    }

    fn _write_contents(target: PyValue, source: PyValue) -> Result<Value> {
        write_contents_impl(_interp, target.0, source.0)
    }

    #[py_name = "_"]
    fn _as_file_dispatch(path: PyValue) -> Result<Value> {
        let res_mod = _interp.load_module("importlib.resources")?;
        let as_file = _interp.get_attr(&res_mod, "as_file")?;
        call_pos(_interp, as_file, &[path.0])
    }
}
