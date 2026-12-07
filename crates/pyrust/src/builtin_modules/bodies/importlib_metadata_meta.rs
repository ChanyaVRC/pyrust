// `importlib.metadata._meta` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/metadata/_meta.py` (issue #3975).
//
// Re-exports the exact `PackageMetadata` from `importlib.metadata` and defines
// `SimplePath` (and ensures `importlib.metadata.SimplePath` is identical).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::Result;
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let typing_mod = interp.load_module("typing")?;
    let protocol_cls = interp.get_attr(&typing_mod, "Protocol")?;
    let any_val = interp.get_attr(&typing_mod, "Any")?;
    let dict_val = interp.get_attr(&typing_mod, "Dict")?;
    let iterator_val = interp.get_attr(&typing_mod, "Iterator")?;
    let list_val = interp.get_attr(&typing_mod, "List")?;
    let optional_val = interp.get_attr(&typing_mod, "Optional")?;
    let typevar_cls = interp.get_attr(&typing_mod, "TypeVar")?;
    let union_val = interp.get_attr(&typing_mod, "Union")?;
    let overload_fn = interp.get_attr(&typing_mod, "overload")?;

    let t_var = call_pos(interp, typevar_cls.clone(), &[Value::string("_T")])?;

    let meta_mod = interp.load_module("importlib.metadata")?;
    let pkg_meta_cls = interp.get_attr(&meta_mod, "PackageMetadata")?;

    // Link `SimplePath` onto `typing.Protocol` and also re-export on `importlib.metadata`
    // if `importlib.metadata` doesn't have it yet so `importlib.metadata.SimplePath is _meta.SimplePath`.
    let sp_val = if let Ok(existing) = interp.get_attr(&meta_mod, "SimplePath") {
        existing
    } else {
        let local_sp = module
            .borrow()
            .get_attr_value("SimplePath")
            .unwrap_or_else(Value::none);
        if let (ValueKind::PyClass(sp_rc), ValueKind::PyClass(proto_rc)) =
            (local_sp.kind(), protocol_cls.kind())
        {
            link_class_bases(sp_rc, vec![Rc::clone(proto_rc)]);
            sp_rc
                .borrow_mut()
                .attrs
                .insert("_is_protocol".to_string(), Value::bool_(true));
            sp_rc.borrow_mut().bump_mutation_version();
        }
        let _ = interp.assign_attr(meta_mod, "SimplePath", local_sp.clone());
        local_sp
    };

    let mut m = module.borrow_mut();
    m.insert_attr("Protocol".to_string(), protocol_cls);
    m.insert_attr("Any".to_string(), any_val);
    m.insert_attr("Dict".to_string(), dict_val);
    m.insert_attr("Iterator".to_string(), iterator_val);
    m.insert_attr("List".to_string(), list_val);
    m.insert_attr("Optional".to_string(), optional_val);
    m.insert_attr("TypeVar".to_string(), typevar_cls);
    m.insert_attr("Union".to_string(), union_val);
    m.insert_attr("overload".to_string(), overload_fn);
    m.insert_attr("_T".to_string(), t_var);
    m.insert_attr("PackageMetadata".to_string(), pkg_meta_cls);
    m.insert_attr("SimplePath".to_string(), sp_val);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.metadata"),
    }

    class SimplePath {
        fn joinpath(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn __truediv__(#[positional_only] _self_val: PyValueRef<'_>, _other: PyValue) -> Result<Value> {
            Ok(Value::none())
        }

        #[getter]
        fn parent(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn read_text(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }
    }
}
