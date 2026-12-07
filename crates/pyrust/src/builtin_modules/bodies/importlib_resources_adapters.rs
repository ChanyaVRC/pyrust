// `importlib.resources._adapters` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/resources/_adapters.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, PySet, Value, ValueKind};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_args_kwargs(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &IndexMap<String, Value>,
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some(k.clone()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn attach_traversable_base(cls_val: &Value, trav_cls: &Value) {
    let (ValueKind::PyClass(cls_rc), ValueKind::PyClass(base_rc)) =
        (cls_val.kind(), trav_cls.kind())
    else {
        return;
    };
    link_class_bases(cls_rc, vec![Rc::clone(base_rc)]);
    let mut cls = cls_rc.borrow_mut();
    if cls.metatype.is_none() {
        cls.metatype = base_rc.borrow().metatype.clone();
    }
    cls.attrs.insert(
        "__abstractmethods__".to_string(),
        pyrust_builtins::frozenset::frozenset(PySet::default()),
    );
    cls.attrs.insert(
        "_abc_impl".to_string(),
        crate::builtin_modules::abc::new_abc_impl(),
    );
    cls.bump_mutation_version();
}

fn io_wrapper_impl(
    interp: &mut Interpreter,
    file: Value,
    mode: &str,
    args: Vec<Value>,
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    match mode {
        "r" => {
            let io_mod = interp.load_module("io")?;
            let wrapper = interp.get_attr(&io_mod, "TextIOWrapper")?;
            let mut pos = Vec::with_capacity(1 + args.len());
            pos.push(file);
            pos.extend(args);
            call_args_kwargs(interp, wrapper, &pos, &kwargs)
        }
        "rb" => Ok(file),
        other => Err(PyError::named(
            "ValueError",
            format!("Invalid mode value '{other}', only 'r' and 'rb' are supported"),
        )),
    }
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let contextlib_mod = interp.load_module("contextlib")?;
    let suppress_cls = interp.get_attr(&contextlib_mod, "suppress")?;

    let io_mod = interp.load_module("io")?;
    let text_io_wrapper = interp.get_attr(&io_mod, "TextIOWrapper")?;

    let abc_mod = interp.load_module("importlib.resources.abc")?;
    let trav_cls = interp.get_attr(&abc_mod, "Traversable")?;

    // Wire `SpecPath`, `ChildPath`, `OrphanPath` onto `CompatibilityFiles` as nested
    // subclasses of `importlib.resources.abc.Traversable`.
    let spec_path = module.borrow_mut().attrs.shift_remove("_SpecPath");
    let child_path = module.borrow_mut().attrs.shift_remove("_ChildPath");
    let orphan_path = module.borrow_mut().attrs.shift_remove("_OrphanPath");

    let compat_opt = module.borrow().get_attr_value("CompatibilityFiles");
    if let Some(compat_val) = compat_opt
        && let ValueKind::PyClass(compat_rc) = compat_val.kind()
    {
        for (nested_name, nested_val) in [
            ("SpecPath", spec_path),
            ("ChildPath", child_path),
            ("OrphanPath", orphan_path),
        ] {
            if let Some(v) = nested_val {
                attach_traversable_base(&v, &trav_cls);
                if let ValueKind::PyClass(nc) = v.kind() {
                    nc.borrow_mut().name = nested_name.to_string();
                }
                compat_rc
                    .borrow_mut()
                    .attrs
                    .insert(nested_name.to_string(), v);
            }
        }
        compat_rc.borrow_mut().bump_mutation_version();
    }

    let mut m = module.borrow_mut();
    m.insert_attr("suppress".to_string(), suppress_cls);
    m.insert_attr("TextIOWrapper".to_string(), text_io_wrapper);
    m.insert_attr("abc".to_string(), abc_mod);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.resources"),
    }

    fn _io_wrapper(
        file: PyValue,
        #[default("r".into())] mode: PyStr<'_>,
        #[varargs] args: Vec<Value>,
        #[varkwargs] kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        io_wrapper_impl(_interp, file.0, &mode.0, args, kwargs)
    }

    class SpecLoaderAdapter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            spec: PyValue,
            #[default(OptionalArg::Omitted)] adapter: OptValueRef<'_>,
        ) -> Result<Value> {
            let loader = match adapter.as_value() {
                Some(ad) => call_pos(_interp, ad.clone(), std::slice::from_ref(&spec.0))?,
                None => _interp.get_attr(&spec.0, "loader")?,
            };
            _interp.assign_attr(self_val.0.clone(), "spec", spec.0)?;
            _interp.assign_attr(self_val.0.clone(), "loader", loader)?;
            Ok(Value::none())
        }

        fn __getattr__(#[positional_only] self_val: PyValueRef<'_>, name: PyStr<'_>) -> Result<Value> {
            let spec = _interp.get_attr(self_val.0, "spec")?;
            _interp.get_attr(&spec, &name.0)
        }
    }

    class TraversableResourcesLoader {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, spec: PyValue) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "spec", spec.0)?;
            Ok(Value::none())
        }

        fn get_resource_reader(
            #[positional_only] self_val: PyValueRef<'_>,
            _name: PyValue,
        ) -> Result<Value> {
            let spec = _interp.get_attr(self_val.0, "spec")?;
            let adapt_mod = _interp.load_module("importlib.resources._adapters")?;
            let compat_cls = _interp.get_attr(&adapt_mod, "CompatibilityFiles")?;
            let compat = call_pos(_interp, compat_cls, &[spec])?;
            let native_fn = _interp.get_attr(&compat, "_native")?;
            call_pos(_interp, native_fn, &[])
        }
    }

    class _SpecPath {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            spec: PyValue,
            reader: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_spec", spec.0)?;
            _interp.assign_attr(self_val.0.clone(), "_reader", reader.0)?;
            Ok(Value::none())
        }

        fn iterdir(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let reader = _interp.get_attr(self_val.0, "_reader")?;
            if !_interp.truthy_value(&reader)? {
                return call_pos(_interp, Value::builtin_function("iter"), &[Value::tuple(Vec::new())]);
            }
            let contents_fn = _interp.get_attr(&reader, "contents")?;
            let names_val = call_pos(_interp, contents_fn, &[])?;
            let names = _interp.collect_iterable(&names_val)?;
            let adapt_mod = _interp.load_module("importlib.resources._adapters")?;
            let compat_cls = _interp.get_attr(&adapt_mod, "CompatibilityFiles")?;
            let child_cls = _interp.get_attr(&compat_cls, "ChildPath")?;
            let mut children = Vec::with_capacity(names.len());
            for name in names {
                children.push(call_pos(_interp, child_cls.clone(), &[reader.clone(), name])?);
            }
            call_pos(_interp, Value::builtin_function("iter"), &[Value::list(children)])
        }

        fn is_file(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::bool_(false))
        }

        fn is_dir(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::bool_(false))
        }

        fn joinpath(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let reader = _interp.get_attr(self_val.0, "_reader")?;
            let adapt_mod = _interp.load_module("importlib.resources._adapters")?;
            let compat_cls = _interp.get_attr(&adapt_mod, "CompatibilityFiles")?;
            if !_interp.truthy_value(&reader)? {
                let orphan_cls = _interp.get_attr(&compat_cls, "OrphanPath")?;
                return call_pos(_interp, orphan_cls, &[other.0]);
            }
            let child_cls = _interp.get_attr(&compat_cls, "ChildPath")?;
            call_pos(_interp, child_cls, &[reader, other.0])
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let spec = _interp.get_attr(self_val.0, "_spec")?;
            _interp.get_attr(&spec, "name")
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default("r".into())] mode: PyStr<'_>,
            #[varargs] args: Vec<Value>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let reader = _interp.get_attr(self_val.0, "_reader")?;
            let open_res = _interp.get_attr(&reader, "open_resource")?;
            let raw = call_pos(_interp, open_res, &[Value::none()])?;
            io_wrapper_impl(_interp, raw, &mode.0, args, kwargs)
        }
    }

    class _ChildPath {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            reader: PyValue,
            name: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_reader", reader.0)?;
            _interp.assign_attr(self_val.0.clone(), "_name", name.0)?;
            Ok(Value::none())
        }

        fn iterdir(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            call_pos(_interp, Value::builtin_function("iter"), &[Value::tuple(Vec::new())])
        }

        fn is_file(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let reader = _interp.get_attr(self_val.0, "_reader")?;
            let name = _interp.get_attr(self_val.0, "_name")?;
            let is_res = _interp.get_attr(&reader, "is_resource")?;
            call_pos(_interp, is_res, &[name])
        }

        fn is_dir(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let is_f = _interp.get_attr(self_val.0, "is_file")?;
            let res = call_pos(_interp, is_f, &[])?;
            Ok(Value::bool_(!_interp.truthy_value(&res)?))
        }

        fn joinpath(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let name = _interp.get_attr(self_val.0, "_name")?;
            let adapt_mod = _interp.load_module("importlib.resources._adapters")?;
            let compat_cls = _interp.get_attr(&adapt_mod, "CompatibilityFiles")?;
            let orphan_cls = _interp.get_attr(&compat_cls, "OrphanPath")?;
            call_pos(_interp, orphan_cls, &[name, other.0])
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_name")
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default("r".into())] mode: PyStr<'_>,
            #[varargs] args: Vec<Value>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let reader = _interp.get_attr(self_val.0, "_reader")?;
            let name = _interp.get_attr(self_val.0, "_name")?;
            let open_res = _interp.get_attr(&reader, "open_resource")?;
            let raw = call_pos(_interp, open_res, &[name])?;
            io_wrapper_impl(_interp, raw, &mode.0, args, kwargs)
        }
    }

    class _OrphanPath {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] path_parts: Vec<Value>,
        ) -> Result<Value> {
            if path_parts.is_empty() {
                return Err(PyError::named(
                    "ValueError",
                    "Need at least one path part to construct a path",
                ));
            }
            _interp.assign_attr(self_val.0.clone(), "_path", Value::tuple(path_parts))?;
            Ok(Value::none())
        }

        fn iterdir(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            call_pos(_interp, Value::builtin_function("iter"), &[Value::tuple(Vec::new())])
        }

        fn is_file(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::bool_(false))
        }

        fn is_dir(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::bool_(false))
        }

        fn joinpath(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let cur = _interp.get_attr(self_val.0, "_path")?;
            let mut parts = _interp.collect_iterable(&cur)?;
            parts.push(other.0);
            let adapt_mod = _interp.load_module("importlib.resources._adapters")?;
            let compat_cls = _interp.get_attr(&adapt_mod, "CompatibilityFiles")?;
            let orphan_cls = _interp.get_attr(&compat_cls, "OrphanPath")?;
            call_pos(_interp, orphan_cls, &parts)
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cur = _interp.get_attr(self_val.0, "_path")?;
            let parts = _interp.collect_iterable(&cur)?;
            Ok(parts.into_iter().last().unwrap_or_else(Value::none))
        }

        fn open(
            #[positional_only] _self_val: PyValueRef<'_>,
            #[default("r".into())] _mode: PyStr<'_>,
            #[varargs] _args: Vec<Value>,
            #[varkwargs] _kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            Err(PyError::named("FileNotFoundError", "Can't open orphan path"))
        }
    }

    class CompatibilityFiles {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, spec: PyValue) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "spec", spec.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn _reader(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let spec = _interp.get_attr(self_val.0, "spec")?;
            let Ok(loader) = _interp.get_attr(&spec, "loader") else {
                return Ok(Value::none());
            };
            let Ok(get_rr) = _interp.get_attr(&loader, "get_resource_reader") else {
                return Ok(Value::none());
            };
            let name = _interp.get_attr(&spec, "name")?;
            match call_pos(_interp, get_rr, &[name]) {
                Ok(v) => Ok(v),
                Err(_) => Ok(Value::none()),
            }
        }

        fn _native(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let reader = _interp.get_attr(self_val.0, "_reader")?;
            if !reader.is_none() && _interp.get_attr(&reader, "files").is_ok() {
                return Ok(reader);
            }
            Ok(self_val.0.clone())
        }

        fn __getattr__(#[positional_only] self_val: PyValueRef<'_>, attr: PyStr<'_>) -> Result<Value> {
            let reader = _interp.get_attr(self_val.0, "_reader")?;
            _interp.get_attr(&reader, &attr.0)
        }

        fn files(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let spec = _interp.get_attr(self_val.0, "spec")?;
            let reader = _interp.get_attr(self_val.0, "_reader")?;
            let adapt_mod = _interp.load_module("importlib.resources._adapters")?;
            let compat_cls = _interp.get_attr(&adapt_mod, "CompatibilityFiles")?;
            let spec_path_cls = _interp.get_attr(&compat_cls, "SpecPath")?;
            call_pos(_interp, spec_path_cls, &[spec, reader])
        }
    }

    fn wrap_spec(package: PyValue) -> Result<Value> {
        let spec = _interp.get_attr(&package.0, "__spec__")?;
        let adapt_mod = _interp.load_module("importlib.resources._adapters")?;
        let adapter_cls = _interp.get_attr(&adapt_mod, "SpecLoaderAdapter")?;
        let loader_cls = _interp.get_attr(&adapt_mod, "TraversableResourcesLoader")?;
        call_pos(_interp, adapter_cls, &[spec, loader_cls])
    }
}
