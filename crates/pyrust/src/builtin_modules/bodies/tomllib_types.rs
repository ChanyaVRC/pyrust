// `tomllib._types` — 100% native-Rust port of CPython 3.12.3's
// `Lib/tomllib/_types.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, primitive_class_by_name};
use crate::value::{PyModule, Value};

fn subscript(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    let op = interp.load_module("operator")?;
    let gi = interp.get_attr(&op, "getitem")?;
    interp.call_function_expanded(
        gi,
        &[
            ExpandedCallArg {
                name: None,
                value: obj.clone(),
            },
            ExpandedCallArg {
                name: None,
                value: key,
            },
        ],
    )
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let typing = interp.load_module("typing")?;
    let any_val = interp.get_attr(&typing, "Any")?;
    let callable_val = interp.get_attr(&typing, "Callable")?;
    let tuple_val = interp.get_attr(&typing, "Tuple")?;

    let int_cls = primitive_class_by_name("int")
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function("int"));
    let str_cls = primitive_class_by_name("str")
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function("str"));

    let parse_float = subscript(
        interp,
        &callable_val,
        Value::tuple(vec![Value::list(vec![str_cls.clone()]), any_val.clone()]),
    )?;
    let key_type = subscript(
        interp,
        &tuple_val,
        Value::tuple(vec![str_cls, Value::ellipsis()]),
    )?;

    let mut m = module.borrow_mut();
    m.insert_attr("Any".to_string(), any_val);
    m.insert_attr("Callable".to_string(), callable_val);
    m.insert_attr("Tuple".to_string(), tuple_val);
    m.insert_attr("ParseFloat".to_string(), parse_float);
    m.insert_attr("Key".to_string(), key_type);
    m.insert_attr("Pos".to_string(), int_cls);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("tomllib"),
    }
}
