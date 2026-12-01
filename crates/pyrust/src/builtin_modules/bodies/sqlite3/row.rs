//! `sqlite3.Row` (`Modules/_sqlite/row.c`): a tuple of column values plus
//! the cursor description, indexable by position, slice, or
//! (ASCII case-insensitive) column name.

use std::rc::Rc;

use super::args::{Clinic, type_error};
use super::engine::{ClassRc, state};
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

/// Native state of a `sqlite3.Row` instance.
pub(super) struct RowState {
    /// The column values (always a `tuple`).
    pub(super) data: Value,
    /// The cursor's `description` when the row was built (`None` or a tuple
    /// of 7-tuples).
    pub(super) description: Value,
}

fn row_state(value: &Value) -> Option<(Value, Value)> {
    try_with_native_state::<RowState, _>(value, |st| (st.data.clone(), st.description.clone()))
}

fn parts(value: &Value) -> Result<(Value, Value)> {
    row_state(value).ok_or_else(|| {
        type_error(format!(
            "descriptor requires a 'sqlite3.Row' object but received a '{}'",
            value_type_name_str(value)
        ))
    })
}

/// A `class` instance holding `data` / `description`.
pub(super) fn make(class: &ClassRc, description: Value, data: Value) -> Result<Value> {
    let instance = super::new_instance(class);
    set_native_state(&instance, RowState { data, description })?;
    Ok(instance)
}

/// `Row.__new__(cls, cursor, data, /)`.
pub(super) fn new(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "Row",
        params: &["cls", "cursor", "data"],
        posonly: 3,
        required: 3,
        maxpos: 3,
    };
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error("Row() takes no keyword arguments"));
    }
    let n = args.len().saturating_sub(1);
    if n != 2 {
        return Err(type_error(format!("Row expected 2 arguments, got {n}")));
    }
    let mut b = SIG.bind(args)?;
    let cls = b.req(0);
    let cursor = b.req(1);
    let data = b.req(2);
    let st = state()?;
    let is_cursor = match cursor.kind() {
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            crate::interpreter::class_is_subclass_of(&class, &st.cursor_type)
        }
        _ => false,
    };
    if !is_cursor {
        return Err(type_error(format!(
            "Row() argument 1 must be sqlite3.Cursor, not {}",
            value_type_name_str(&cursor)
        )));
    }
    let is_tuple = matches!(data.kind(), ValueKind::Tuple(_))
        || crate::interpreter::builtin_data_backing(&data).is_some_and(|b| b.is_tuple());
    if !is_tuple {
        return Err(type_error(format!(
            "Row() argument 2 must be tuple, not {}",
            value_type_name_str(&data)
        )));
    }
    let ValueKind::PyClass(class) = cls.kind() else {
        return Err(type_error("Row.__new__(X): X is not a type object"));
    };
    let description = super::cursor::get_description(&cursor)?;
    make(class, description, data)
}

/// The column names of a `description` tuple.
fn names(description: &Value) -> Vec<Value> {
    description
        .as_tuple()
        .map(|cols| {
            cols.iter()
                .map(|col| {
                    col.as_tuple()
                        .and_then(|c| c.first().cloned())
                        .unwrap_or_else(Value::none)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `equal_ignore_case`.
fn equal_ignore_case(interp: &mut Interpreter, left: &Value, right: &Value) -> Result<bool> {
    if interp.values_richcompare_eq(left, right)? {
        return Ok(true);
    }
    let (Some(a), Some(b)) = (left.as_str(), right.as_str()) else {
        return Ok(false);
    };
    Ok(a.is_ascii() && b.is_ascii() && a.eq_ignore_ascii_case(b))
}

/// `Row.__getitem__`.
pub(super) fn getitem(interp: &mut Interpreter, this: &Value, key: &Value) -> Result<Value> {
    let (data, description) = parts(this)?;
    if super::args::is_int(key) {
        let items = data.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
        let index = interp.value_to_index(key, |_| type_error("index"))?;
        let len = items.len() as i64;
        let idx = match index.kind() {
            ValueKind::Int(n) => Some(if n < 0 { n + len } else { n }),
            ValueKind::Bool(b) => Some(i64::from(b)),
            _ => None,
        };
        return match idx {
            Some(i) if (0..len).contains(&i) => Ok(items[i as usize].clone()),
            _ => Err(PyError::named(
                "IndexError",
                "tuple index out of range".to_string(),
            )),
        };
    }
    if key.as_str().is_some() || super::args::str_text(key).is_some() {
        let data_items = data.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
        for (i, name) in names(&description).iter().enumerate() {
            if equal_ignore_case(interp, key, name)? {
                return Ok(data_items.get(i).cloned().unwrap_or_else(Value::none));
            }
        }
        return Err(PyError::named(
            "IndexError",
            "No item with that key".to_string(),
        ));
    }
    if is_slice(key) {
        return interp.eval_index(&data, key.clone());
    }
    Err(PyError::named(
        "IndexError",
        "Index must be int or string".to_string(),
    ))
}

fn is_slice(value: &Value) -> bool {
    value_type_name_str(value) == "slice"
}

/// `Row.__len__`.
pub(super) fn len(this: &Value) -> Result<Value> {
    let (data, _) = parts(this)?;
    Ok(Value::int(data.as_tuple().map_or(0, <[Value]>::len) as i64))
}

/// `Row.__iter__`.
pub(super) fn iter(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let (data, _) = parts(this)?;
    crate::interpreter::make_iterator(interp, &data)
}

/// `Row.keys()`.
pub(super) fn keys(this: &Value) -> Result<Value> {
    let (_, description) = parts(this)?;
    if description.is_none() {
        // `PyTuple_Size(None)` leaves a SystemError behind in 3.12.
        return Err(PyError::named(
            "SystemError",
            "<method 'keys' of 'sqlite3.Row' objects> returned a result with an exception set"
                .to_string(),
        ));
    }
    Ok(Value::list(names(&description)))
}

/// `Row.__hash__`: `hash(description) ^ hash(data)`.
pub(super) fn hash(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let (data, description) = parts(this)?;
    let h1 = crate::interpreter::hash_value_with_interp(interp, &description)?;
    let h2 = crate::interpreter::hash_value_with_interp(interp, &data)?;
    let h = h1 ^ h2;
    Ok(Value::int(if h == -1 { -2 } else { h }))
}

/// `Row.__eq__` / `Row.__ne__`.
pub(super) fn richcompare(
    interp: &mut Interpreter,
    this: &Value,
    other: &Value,
    eq: bool,
) -> Result<Value> {
    let Some((other_data, other_desc)) = row_state(other) else {
        return Ok(Value::not_implemented());
    };
    let (data, description) = parts(this)?;
    if interp.values_richcompare_eq(&description, &other_desc)? {
        let op = if eq {
            crate::ast::BinaryOp::Eq
        } else {
            crate::ast::BinaryOp::Ne
        };
        return interp.eval_binary(data, op, other_data);
    }
    Ok(Value::bool_(!eq))
}
