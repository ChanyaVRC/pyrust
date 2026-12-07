// `zipfile._path` package — 100% native-Rust port of CPython 3.12.3's
// `Lib/zipfile/_path/__init__.py` (issue #3975).
//
// Re-exports the exact `Path`, `CompleteDirs`, and `FastLookup` classes from
// `zipfile`, attaches `zipfile._path.glob` and `translate`, and exposes the
// helper functions and `InitializedState` mixin.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, PySet, Value};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn ancestry_vec(path: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut cur = path.trim_end_matches('/');
    while !cur.is_empty() && cur != "/" {
        out.push(Value::string(cur));
        match cur.rfind('/') {
            Some(0) => cur = "/",
            Some(idx) => cur = &cur[..idx],
            None => cur = "",
        }
    }
    out
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let io_mod = interp.load_module("io")?;
    let posixpath_mod = interp.load_module("posixpath")?;
    let zipfile_mod = interp.load_module("zipfile")?;
    let itertools_mod = interp.load_module("itertools")?;
    let contextlib_mod = interp.load_module("contextlib")?;
    let pathlib_mod = interp.load_module("pathlib")?;
    let re_mod = interp.load_module("re")?;
    let glob_mod = interp.load_module("zipfile._path.glob")?;

    let path_cls = interp.get_attr(&zipfile_mod, "Path")?;
    let complete_dirs = interp.get_attr(&zipfile_mod, "CompleteDirs")?;
    let fast_lookup = interp.get_attr(&zipfile_mod, "FastLookup")?;
    let translate_fn = interp.get_attr(&glob_mod, "translate")?;

    // `_dedupe = dict.fromkeys` matching CPython 3.12.3 `Lib/zipfile/_path/__init__.py`.
    let dict_cls = Value::builtin_function("dict");
    let dedupe = interp
        .get_attr(&dict_cls, "fromkeys")
        .unwrap_or_else(|_| Value::builtin_function("zipfile._path._dedupe_fallback"));

    let mut m = module.borrow_mut();
    m.insert_attr("io".to_string(), io_mod);
    m.insert_attr("posixpath".to_string(), posixpath_mod);
    m.insert_attr("zipfile".to_string(), zipfile_mod);
    m.insert_attr("itertools".to_string(), itertools_mod);
    m.insert_attr("contextlib".to_string(), contextlib_mod);
    m.insert_attr("pathlib".to_string(), pathlib_mod);
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("glob".to_string(), glob_mod);
    m.insert_attr("translate".to_string(), translate_fn);
    m.insert_attr("_dedupe".to_string(), dedupe);
    m.insert_attr("CompleteDirs".to_string(), complete_dirs);
    m.insert_attr("FastLookup".to_string(), fast_lookup);
    m.insert_attr("Path".to_string(), path_cls);
    m.attrs.shift_remove("_dedupe_fallback");
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("zipfile._path"),
        "__path__" => Value::list(Vec::new()),
        "__all__" => Value::list(vec![Value::string("Path")]),
    }

    class InitializedState {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: Vec<Value>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let mut kw_dict = PyDict::default();
            for (k, v) in kwargs {
                kw_dict.insert(PyKey::str_from(&k), v);
            }
            _interp.assign_attr(self_val.0.clone(), "__args", Value::tuple(args))?;
            _interp.assign_attr(self_val.0.clone(), "__kwargs", Value::dict(kw_dict))?;
            Ok(Value::none())
        }
    }

    fn _dedupe_fallback(iterable: PyValue) -> Result<Value> {
        let items = _interp.collect_iterable(&iterable.0)?;
        let out = Value::dict(PyDict::default());
        let setitem = _interp.get_attr(&out, "__setitem__")?;
        for item in items {
            call_pos(_interp, setitem.clone(), &[item, Value::none()])?;
        }
        Ok(out)
    }

    fn _ancestry(path: PyStr<'_>) -> Result<Value> {
        Ok(Value::list(ancestry_vec(&path.0)))
    }

    fn _parents(path: PyStr<'_>) -> Result<Value> {
        let items = ancestry_vec(&path.0);
        let rest = if items.len() > 1 {
            items[1..].to_vec()
        } else {
            Vec::new()
        };
        Ok(Value::list(rest))
    }

    fn _difference(minuend: PyValue, subtrahend: PyValue) -> Result<Value> {
        let min_items = _interp.collect_iterable(&minuend.0)?;
        let sub_items = _interp.collect_iterable(&subtrahend.0)?;
        let sub_set = Value::set(PySet::default());
        let add_fn = _interp.get_attr(&sub_set, "add")?;
        for item in sub_items {
            let _ = call_pos(_interp, add_fn.clone(), &[item]);
        }
        let contains_fn = _interp.get_attr(&sub_set, "__contains__")?;
        let mut out = Vec::new();
        for item in min_items {
            let present = call_pos(_interp, contains_fn.clone(), std::slice::from_ref(&item))
                .and_then(|v| _interp.truthy_value(&v))
                .unwrap_or(false);
            if !present {
                out.push(item);
            }
        }
        call_pos(_interp, Value::builtin_function("iter"), &[Value::list(out)])
    }

    fn _extract_text_encoding(
        #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
        #[varargs] args: Vec<Value>,
        #[varkwargs] kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        let enc = encoding
            .as_value()
            .cloned()
            .unwrap_or_else(Value::none);
        let mut kw_dict = PyDict::default();
        for (k, v) in kwargs {
            kw_dict.insert(PyKey::str_from(&k), v);
        }
        Ok(Value::tuple(vec![
            enc,
            Value::tuple(args),
            Value::dict(kw_dict),
        ]))
    }
}
