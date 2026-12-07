// `importlib.metadata._itertools` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/metadata/_itertools.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue};
use crate::interpreter::{ExpandedCallArg, Interpreter, primitive_class_by_name};
use crate::value::{PyModule, PySet, Value};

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
    let itertools_mod = interp.load_module("itertools")?;
    let filterfalse = interp.get_attr(&itertools_mod, "filterfalse")?;
    module
        .borrow_mut()
        .insert_attr("filterfalse".to_string(), filterfalse);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.metadata"),
    }

    fn unique_everseen(
        iterable: PyValue,
        #[default(OptionalArg::Omitted)] key: OptValueRef<'_>,
    ) -> Result<Value> {
        let items = _interp.collect_iterable(&iterable.0)?;
        let seen = Value::set(PySet::default());
        let contains_fn = _interp.get_attr(&seen, "__contains__")?;
        let add_fn = _interp.get_attr(&seen, "add")?;
        let key_fn = key.as_value().filter(|v| !v.is_none()).cloned();

        let mut out: Vec<Value> = Vec::new();
        for elem in items {
            let k = match &key_fn {
                Some(kf) => call_pos(_interp, kf.clone(), std::slice::from_ref(&elem))?,
                None => elem.clone(),
            };
            let is_seen = call_pos(_interp, contains_fn.clone(), std::slice::from_ref(&k))?;
            if !_interp.truthy_value(&is_seen)? {
                call_pos(_interp, add_fn.clone(), &[k])?;
                out.push(elem);
            }
        }
        call_pos(_interp, Value::builtin_function("iter"), &[Value::list(out)])
    }

    fn always_iterable(
        obj: PyValue,
        #[default(OptionalArg::Omitted)] base_type: OptValueRef<'_>,
    ) -> Result<Value> {
        let iter_fn = Value::builtin_function("iter");
        if obj.0.is_none() {
            return call_pos(_interp, iter_fn, &[Value::tuple(Vec::new())]);
        }

        let effective_base_type = match base_type {
            OptionalArg::Omitted => {
                let str_cls = primitive_class_by_name("str")
                    .map(Value::py_class)
                    .unwrap_or_else(|| Value::builtin_function("str"));
                let bytes_cls = primitive_class_by_name("bytes")
                    .map(Value::py_class)
                    .unwrap_or_else(|| Value::builtin_function("bytes"));
                Some(Value::tuple(vec![str_cls, bytes_cls]))
            }
            OptionalArg::Provided(v) if v.0.is_none() => None,
            OptionalArg::Provided(v) => Some(v.0.clone()),
        };

        if let Some(bt) = effective_base_type {
            let isinst = call_pos(
                _interp,
                Value::builtin_function("isinstance"),
                &[obj.0.clone(), bt],
            )?;
            if _interp.truthy_value(&isinst)? {
                return call_pos(_interp, iter_fn, &[Value::tuple(vec![obj.0])]);
            }
        }

        match call_pos(_interp, iter_fn.clone(), std::slice::from_ref(&obj.0)) {
            Ok(it) => Ok(it),
            Err(e) if e.class_name_is("TypeError") => {
                call_pos(_interp, iter_fn, &[Value::tuple(vec![obj.0])])
            }
            Err(e) => Err(e),
        }
    }
}
