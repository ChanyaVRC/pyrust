// `importlib.metadata._collections` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/metadata/_collections.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValue, PyValueRef};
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
    let collections_mod = interp.load_module("collections")?;
    let defaultdict_val = interp.get_attr(&collections_mod, "defaultdict")?;
    let namedtuple_fn = interp.get_attr(&collections_mod, "namedtuple")?;

    // Link `FreezableDefaultDict` onto `collections.defaultdict`.
    let fdd_opt = module.borrow().get_attr_value("FreezableDefaultDict");
    if let (Some(fdd), ValueKind::PyClass(dd_rc)) = (fdd_opt, defaultdict_val.kind())
        && let ValueKind::PyClass(fdd_rc) = fdd.kind()
    {
        link_class_bases(fdd_rc, vec![Rc::clone(dd_rc)]);
        fdd_rc.borrow_mut().bump_mutation_version();
    }

    // Build `Pair` subclassing `collections.namedtuple("Pair", "name value")`.
    let pair_base = call_pos(
        interp,
        namedtuple_fn,
        &[Value::string("Pair"), Value::string("name value")],
    )?;
    let pair_opt = module.borrow().get_attr_value("Pair");
    if let (Some(pair_val), ValueKind::PyClass(base_rc)) = (pair_opt, pair_base.kind())
        && let ValueKind::PyClass(pair_rc) = pair_val.kind()
    {
        link_class_bases(pair_rc, vec![Rc::clone(base_rc)]);
        pair_rc.borrow_mut().bump_mutation_version();
    }

    module
        .borrow_mut()
        .insert_attr("collections".to_string(), collections_mod);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.metadata"),
    }

    class FreezableDefaultDict {
        fn __missing__(#[positional_only] self_val: PyValueRef<'_>, key: PyValue) -> Result<Value> {
            let is_frozen = _interp
                .get_attr(self_val.0, "_frozen")
                .ok()
                .is_some_and(|v| !v.is_none());
            if is_frozen {
                let factory = _interp.get_attr(self_val.0, "default_factory")?;
                if factory.is_none() {
                    return Err(PyError::named("KeyError", format!("{:?}", key.0)));
                }
                return call_pos(_interp, factory, &[]);
            }
            let collections_mod = _interp.load_module("collections")?;
            let dd_cls = _interp.get_attr(&collections_mod, "defaultdict")?;
            let dd_missing = _interp.get_attr(&dd_cls, "__missing__")?;
            call_pos(_interp, dd_missing, &[self_val.0.clone(), key.0])
        }

        fn freeze(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_frozen", Value::bool_(true))?;
            Ok(Value::none())
        }
    }

    class Pair {
        #[classmethod]
        fn parse(#[positional_only] cls: PyValueRef<'_>, text: PyStr<'_>) -> Result<Value> {
            let parts: Vec<&str> = text.0.splitn(2, '=').map(str::trim).collect();
            let args: Vec<Value> = parts.into_iter().map(Value::string).collect();
            call_pos(_interp, cls.0.clone(), &args)
        }
    }
}
