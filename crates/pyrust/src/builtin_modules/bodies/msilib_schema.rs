// `msilib.schema` module — 100% native-Rust CPython 3.12.3 implementation
// (PEP 594, issue #4001).
//
// Reference: CPython 3.12 `Lib/msilib/schema.py`

#[path = "msilib_schema/data.rs"]
mod data;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{InstanceAttrs, PyInstance, PyModule, Value, ValueKind};

fn opt_str_val(v: Option<&str>) -> Value {
    match v {
        Some(s) => Value::string(s),
        None => Value::none(),
    }
}

fn opt_int_val(v: Option<i64>) -> Value {
    match v {
        Some(n) => Value::int(n),
        None => Value::none(),
    }
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let msilib_mod = interp.load_module("msilib")?;
    let table_cls_val = interp.get_attr(&msilib_mod, "Table")?;
    let table_cls = match table_cls_val.kind() {
        ValueKind::PyClass(rc) => Rc::clone(rc),
        _ => {
            return Err(PyError::runtime(
                "internal: msilib.Table is not a class".to_string(),
            ));
        }
    };

    let mut tables_list = Vec::with_capacity(data::TABLES.len());
    let mut table_entries = Vec::with_capacity(data::TABLES.len());

    for tbl in data::TABLES {
        let mut fields_vec = Vec::with_capacity(tbl.fields.len());
        for &(idx, fname, ftype) in tbl.fields {
            fields_vec.push(Value::tuple(vec![
                Value::int(idx),
                Value::string(fname),
                Value::int(ftype),
            ]));
        }
        let mut attrs = InstanceAttrs::new();
        attrs.insert("name", Value::string(tbl.name));
        attrs.insert("fields", Value::list(fields_vec));
        let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class: Rc::clone(&table_cls),
            attrs,
        })));
        tables_list.push(inst.clone());
        table_entries.push((tbl.name.to_string(), inst));
    }

    let mut val_records = Vec::with_capacity(data::VALIDATION_RECORDS.len());
    for &(c0, c1, c2, c3, c4, c5, c6, c7, c8, c9) in data::VALIDATION_RECORDS {
        val_records.push(Value::tuple(vec![
            Value::string(c0),
            Value::string(c1),
            Value::string(c2),
            opt_int_val(c3),
            opt_int_val(c4),
            opt_str_val(c5),
            opt_int_val(c6),
            opt_str_val(c7),
            opt_str_val(c8),
            opt_str_val(c9),
        ]));
    }

    let mut m = module.borrow_mut();
    m.insert_attr("Table".to_string(), table_cls_val);
    for (name, inst) in table_entries {
        m.insert_attr(name, inst);
    }
    m.insert_attr("tables".to_string(), Value::list(tables_list));
    m.insert_attr("_Validation_records".to_string(), Value::list(val_records));
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::none(),
    }
}
