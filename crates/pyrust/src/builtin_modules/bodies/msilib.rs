// `msilib` package — 100% native-Rust Windows CPython 3.12.3 implementation
// (PEP 594, issue #4001).
//
// Emits CPython 3.12.3's `DeprecationWarning` on import:
//   "'msilib' is deprecated and slated for removal in Python 3.13"
//
// Reference: CPython 3.12 `Lib/msilib/__init__.py`

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, instantiate_exception, lookup_exc_class, value_type_name_str,
};
use crate::value::{PyDict, PyModule, Value, ValueKind};

// ── Schema bitmask constants (matching CPython 3.12 `Lib/msilib/__init__.py`) ─

const DATASIZEMASK: i64 = 0x00ff;
const TYPE_VALID: i64 = 0x0100;
const TYPE_LOCALIZABLE: i64 = 0x0200;

const TYPEMASK: i64 = 0x0c00;
const TYPE_LONG: i64 = 0x0000;
const TYPE_SHORT: i64 = 0x0400;
const TYPE_STRING: i64 = 0x0c00;
const TYPE_BINARY: i64 = 0x0800;

const TYPE_NULLABLE: i64 = 0x1000;
const TYPE_KEY: i64 = 0x2000;
const KNOWNBITS: i64 =
    DATASIZEMASK | TYPE_VALID | TYPE_LOCALIZABLE | TYPEMASK | TYPE_NULLABLE | TYPE_KEY;

const MSI_REEXPORTS: &[&str] = &[
    "CreateRecord",
    "FCICreate",
    "MSICOLINFO_NAMES",
    "MSICOLINFO_TYPES",
    "MSIDBOPEN_CREATE",
    "MSIDBOPEN_CREATEDIRECT",
    "MSIDBOPEN_DIRECT",
    "MSIDBOPEN_PATCHFILE",
    "MSIDBOPEN_READONLY",
    "MSIDBOPEN_TRANSACT",
    "MSIError",
    "MSIMODIFY_ASSIGN",
    "MSIMODIFY_DELETE",
    "MSIMODIFY_INSERT",
    "MSIMODIFY_INSERT_TEMPORARY",
    "MSIMODIFY_MERGE",
    "MSIMODIFY_REFRESH",
    "MSIMODIFY_REPLACE",
    "MSIMODIFY_SEEK",
    "MSIMODIFY_UPDATE",
    "MSIMODIFY_VALIDATE",
    "MSIMODIFY_VALIDATE_DELETE",
    "MSIMODIFY_VALIDATE_FIELD",
    "MSIMODIFY_VALIDATE_NEW",
    "OpenDatabase",
    "PID_APPNAME",
    "PID_AUTHOR",
    "PID_CHARCOUNT",
    "PID_CODEPAGE",
    "PID_COMMENTS",
    "PID_CREATE_DTM",
    "PID_KEYWORDS",
    "PID_LASTAUTHOR",
    "PID_LASTPRINTED",
    "PID_LASTSAVE_DTM",
    "PID_PAGECOUNT",
    "PID_REVNUMBER",
    "PID_SECURITY",
    "PID_SUBJECT",
    "PID_TEMPLATE",
    "PID_TITLE",
    "PID_WORDCOUNT",
    "UuidCreate",
];

// ── Signatures ───────────────────────────────────────────────────────────────

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_CHANGE_SEQUENCE: Sig = sig("change_sequence", &["seq", "action", "seqno", "cond"], 2);
const SIG_ADD_DATA: Sig = sig("add_data", &["db", "table", "values"], 0);
const SIG_ADD_STREAM: Sig = sig("add_stream", &["db", "name", "path"], 0);
const SIG_INIT_DATABASE: Sig = sig(
    "init_database",
    &[
        "name",
        "schema",
        "ProductName",
        "ProductCode",
        "ProductVersion",
        "Manufacturer",
    ],
    0,
);
const SIG_ADD_TABLES: Sig = sig("add_tables", &["db", "module"], 0);
const SIG_MAKE_ID: Sig = sig("make_id", &["str"], 0);
const SIG_GEN_UUID: Sig = sig("gen_uuid", &[], 0);

const SIG_TABLE_INIT: Sig = sig("Table.__init__", &["self", "name"], 0);
const SIG_TABLE_ADD_FIELD: Sig = sig("Table.add_field", &["self", "index", "name", "type"], 0);
const SIG_TABLE_SQL: Sig = sig("Table.sql", &["self"], 0);
const SIG_TABLE_CREATE: Sig = sig("Table.create", &["self", "db"], 0);

const SIG_BINARY_INIT: Sig = sig("Binary.__init__", &["self", "fname"], 0);
const SIG_BINARY_REPR: Sig = sig("Binary.__repr__", &["self"], 0);

const SIG_CAB_INIT: Sig = sig("CAB.__init__", &["self", "name"], 0);
const SIG_CAB_GEN_ID: Sig = sig("CAB.gen_id", &["self", "file"], 0);
const SIG_CAB_APPEND: Sig = sig("CAB.append", &["self", "full", "file", "logical"], 0);
const SIG_CAB_COMMIT: Sig = sig("CAB.commit", &["self", "db"], 0);

const SIG_DIR_INIT: Sig = sig(
    "Directory.__init__",
    &[
        "self",
        "db",
        "cab",
        "basedir",
        "physical",
        "_logical",
        "default",
        "componentflags",
    ],
    1,
);
const SIG_DIR_START_COMPONENT: Sig = sig(
    "Directory.start_component",
    &["self", "component", "feature", "flags", "keyfile", "uuid"],
    5,
);
const SIG_DIR_MAKE_SHORT: Sig = sig("Directory.make_short", &["self", "file"], 0);
const SIG_DIR_ADD_FILE: Sig = sig(
    "Directory.add_file",
    &["self", "file", "src", "version", "language"],
    3,
);
const SIG_DIR_GLOB: Sig = sig("Directory.glob", &["self", "pattern", "exclude"], 1);
const SIG_DIR_REMOVE_PYC: Sig = sig("Directory.remove_pyc", &["self"], 0);

const SIG_FEATURE_INIT: Sig = sig(
    "Feature.__init__",
    &[
        "self",
        "db",
        "id",
        "title",
        "desc",
        "display",
        "level",
        "parent",
        "directory",
        "attributes",
    ],
    4,
);
const SIG_FEATURE_SET_CURRENT: Sig = sig("Feature.set_current", &["self"], 0);

const SIG_CONTROL_INIT: Sig = sig("Control.__init__", &["self", "dlg", "name"], 0);
const SIG_CONTROL_EVENT: Sig = sig(
    "Control.event",
    &["self", "event", "argument", "condition", "ordering"],
    2,
);
const SIG_CONTROL_MAPPING: Sig = sig("Control.mapping", &["self", "event", "attribute"], 0);
const SIG_CONTROL_CONDITION: Sig = sig("Control.condition", &["self", "action", "condition"], 0);

const SIG_RADIO_INIT: Sig = sig(
    "RadioButtonGroup.__init__",
    &["self", "dlg", "name", "property"],
    0,
);
const SIG_RADIO_ADD: Sig = sig(
    "RadioButtonGroup.add",
    &["self", "name", "x", "y", "w", "h", "text", "value"],
    1,
);

const SIG_DIALOG_INIT: Sig = sig(
    "Dialog.__init__",
    &[
        "self", "db", "name", "x", "y", "w", "h", "attr", "title", "first", "default", "cancel",
    ],
    0,
);
const SIG_DIALOG_CONTROL: Sig = sig(
    "Dialog.control",
    &[
        "self", "name", "type", "x", "y", "w", "h", "attr", "prop", "text", "next", "help",
    ],
    0,
);
const SIG_DIALOG_TEXT: Sig = sig(
    "Dialog.text",
    &["self", "name", "x", "y", "w", "h", "attr", "text"],
    0,
);
const SIG_DIALOG_BITMAP: Sig = sig(
    "Dialog.bitmap",
    &["self", "name", "x", "y", "w", "h", "text"],
    0,
);
const SIG_DIALOG_LINE: Sig = sig("Dialog.line", &["self", "name", "x", "y", "w", "h"], 0);
const SIG_DIALOG_PUSHBUTTON: Sig = sig(
    "Dialog.pushbutton",
    &["self", "name", "x", "y", "w", "h", "attr", "text", "next"],
    0,
);
const SIG_DIALOG_RADIOGROUP: Sig = sig(
    "Dialog.radiogroup",
    &[
        "self", "name", "x", "y", "w", "h", "attr", "prop", "text", "next",
    ],
    0,
);
const SIG_DIALOG_CHECKBOX: Sig = sig(
    "Dialog.checkbox",
    &[
        "self", "name", "x", "y", "w", "h", "attr", "prop", "text", "next",
    ],
    0,
);

// ── Interpreter plumbing ─────────────────────────────────────────────────────

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some((*name).to_string()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &expanded)
}

fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    call_kw(interp, callee, pos, &[])
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, pos)
}

fn builtin(interp: &mut Interpreter, name: &'static str, pos: &[Value]) -> Result<Value> {
    call_pos(interp, Value::builtin_function(name), pos)
}

fn msilib_mod(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("msilib")
}

fn msilib_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = msilib_mod(interp)?;
    interp.get_attr(&m, name)
}

fn msi_mod(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("_msi")
}

fn raise_msi_error(interp: &mut Interpreter, msg: String) -> PyError {
    if let Ok(m) = msi_mod(interp)
        && let Ok(cls_val) = interp.get_attr(&m, "MSIError")
        && let ValueKind::PyClass(cls) = cls_val.kind()
    {
        return PyError::raised(instantiate_exception(
            Rc::clone(cls),
            vec![Value::string(msg)],
        ));
    }
    PyError::runtime(msg)
}

fn truthy(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    interp.truthy_value(val)
}

fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let res = interp.eval_in(container.clone(), item.clone())?;
    truthy(interp, &res)
}

fn values_equal(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let r = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &r)
}

fn isinstance(interp: &mut Interpreter, obj: &Value, cls: Value) -> Result<bool> {
    let v = builtin(interp, "isinstance", &[obj.clone(), cls])?;
    truthy(interp, &v)
}

fn py_repr(interp: &mut Interpreter, val: &Value) -> Result<String> {
    let r = builtin(interp, "repr", std::slice::from_ref(val))?;
    Ok(r.as_str().unwrap_or("").to_string())
}

fn require_str<'a>(val: &'a Value, ctx: &str) -> Result<&'a str> {
    val.as_str().ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!("{ctx} expected str, got {}", value_type_name_str(val)),
        )
    })
}

fn require_i64(val: &Value, ctx: &str) -> Result<i64> {
    match val.kind() {
        ValueKind::Int(n) => Ok(n),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        _ => Err(PyError::named(
            "TypeError",
            format!("{ctx} expected int, got {}", value_type_name_str(val)),
        )),
    }
}

fn is_amd64(interp: &mut Interpreter) -> bool {
    if let Ok(v) = msilib_attr(interp, "AMD64") {
        return truthy(interp, &v).unwrap_or(cfg!(target_arch = "x86_64"));
    }
    cfg!(target_arch = "x86_64")
}

// ── Top-level functions ──────────────────────────────────────────────────────

fn make_id_str(s: &str) -> Result<String> {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let Some(first) = out.chars().next() else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    if first.is_ascii_digit() || first == '.' {
        out.insert(0, '_');
    }
    Ok(out)
}

fn make_id_impl(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_MAKE_ID, args)?;
    let s_val = b.take_or_none(0);
    let s = require_str(&s_val, "make_id")?;
    Ok(Value::string(make_id_str(s)?))
}

fn gen_uuid_str(interp: &mut Interpreter) -> Result<String> {
    let m = msi_mod(interp)?;
    let uuid_val = call_method(interp, &m, "UuidCreate", &[])?;
    let s = uuid_val.as_str().unwrap_or("");
    Ok(format!("{{{}}}", s.to_ascii_uppercase()))
}

fn gen_uuid_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args::bind(&SIG_GEN_UUID, args)?;
    Ok(Value::string(gen_uuid_str(interp)?))
}

fn change_sequence_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CHANGE_SEQUENCE, args)?;
    let seq = b.take_or_none(0);
    let action = b.take_or_none(1);
    let unspecified = msilib_attr(interp, "_Unspecified")?;
    let seqno_opt = b.take(2);
    let cond_opt = b.take(3);

    let len_val = builtin(interp, "len", std::slice::from_ref(&seq))?;
    let n = require_i64(&len_val, "change_sequence")?;
    for i in 0..n {
        let idx = Value::int(i);
        let item = interp.eval_index(&seq, idx.clone())?;
        let item_action = interp.eval_index(&item, Value::int(0))?;
        if values_equal(interp, &item_action, &action)? {
            let final_cond = match &cond_opt {
                Some(c) if !c.is_identical_to(&unspecified) => c.clone(),
                _ => interp.eval_index(&item, Value::int(1))?,
            };
            let final_seqno = match &seqno_opt {
                Some(s) if !s.is_identical_to(&unspecified) => s.clone(),
                _ => interp.eval_index(&item, Value::int(2))?,
            };
            let replacement = Value::tuple(vec![action, final_cond, final_seqno]);
            call_method(interp, &seq, "__setitem__", &[idx, replacement])?;
            return Ok(Value::none());
        }
    }
    Err(PyError::named(
        "ValueError",
        "Action not found in sequence".to_string(),
    ))
}

fn add_data_inner(interp: &mut Interpreter, db: &Value, table: &str, values: &Value) -> Result<()> {
    let sql = format!("SELECT * FROM `{table}`");
    let view = call_method(interp, db, "OpenView", &[Value::string(sql)])?;
    let col_info = call_method(interp, &view, "GetColumnInfo", &[Value::int(0)])?;
    let count_val = call_method(interp, &col_info, "GetFieldCount", &[])?;
    let count = require_i64(&count_val, "add_data")? as usize;

    let msi = msi_mod(interp)?;
    let record = call_method(interp, &msi, "CreateRecord", &[Value::int(count as i64)])?;
    let binary_cls = msilib_attr(interp, "Binary")?;
    let rows = interp.collect_iterable(values)?;

    for row in rows {
        let fields = interp.collect_iterable(&row)?;
        if fields.len() != count {
            let _ = call_method(interp, &view, "Close", &[]);
            return Err(PyError::named(
                "AssertionError",
                py_repr(interp, &row).unwrap_or_default(),
            ));
        }
        for (i, field) in fields.iter().enumerate() {
            let col_idx = Value::int((i + 1) as i64);
            match field.kind() {
                ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_) => {
                    call_method(interp, &record, "SetInteger", &[col_idx, field.clone()])?;
                }
                ValueKind::Str(_) => {
                    call_method(interp, &record, "SetString", &[col_idx, field.clone()])?;
                }
                ValueKind::None => {}
                _ => {
                    if isinstance(interp, field, binary_cls.clone())? {
                        let fname = interp.get_attr(field, "name")?;
                        call_method(interp, &record, "SetStream", &[col_idx, fname])?;
                    } else {
                        let _ = call_method(interp, &view, "Close", &[]);
                        return Err(PyError::named(
                            "TypeError",
                            format!("Unsupported type {}", value_type_name_str(field)),
                        ));
                    }
                }
            }
        }
        if call_method(interp, &view, "Modify", &[Value::int(1), record.clone()]).is_err() {
            let _ = call_method(interp, &view, "Close", &[]);
            let vals_repr = py_repr(interp, values).unwrap_or_default();
            return Err(raise_msi_error(
                interp,
                format!("Could not insert {vals_repr} into {table}"),
            ));
        }
        call_method(interp, &record, "ClearData", &[])?;
    }
    call_method(interp, &view, "Close", &[])?;
    Ok(())
}

fn add_data_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_ADD_DATA, args)?;
    let db = b.take_or_none(0);
    let table_val = b.take_or_none(1);
    let table = require_str(&table_val, "add_data")?;
    let values = b.take_or_none(2);
    add_data_inner(interp, &db, table, &values)?;
    Ok(Value::none())
}

fn add_stream_inner(interp: &mut Interpreter, db: &Value, name: &str, path: &str) -> Result<()> {
    let sql = format!("INSERT INTO _Streams (Name, Data) VALUES ('{name}', ?)");
    let view = call_method(interp, db, "OpenView", &[Value::string(sql)])?;
    let msi = msi_mod(interp)?;
    let record = call_method(interp, &msi, "CreateRecord", &[Value::int(1)])?;
    call_method(
        interp,
        &record,
        "SetStream",
        &[Value::int(1), Value::string(path)],
    )?;
    call_method(interp, &view, "Execute", &[record])?;
    call_method(interp, &view, "Close", &[])?;
    Ok(())
}

fn add_stream_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_ADD_STREAM, args)?;
    let db = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let name = require_str(&name_val, "add_stream")?;
    let path_val = b.take_or_none(2);
    let path = require_str(&path_val, "add_stream")?;
    add_stream_inner(interp, &db, name, path)?;
    Ok(Value::none())
}

fn init_database_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_INIT_DATABASE, args)?;
    let name_val = b.take_or_none(0);
    let name = require_str(&name_val, "init_database")?;
    let schema = b.take_or_none(1);
    let product_name = b.take_or_none(2);
    let product_code_val = b.take_or_none(3);
    let product_code = require_str(&product_code_val, "init_database")?.to_ascii_uppercase();
    let product_version = b.take_or_none(4);
    let manufacturer = b.take_or_none(5);

    let _ = std::fs::remove_file(name);

    let msi = msi_mod(interp)?;
    let db = call_method(
        interp,
        &msi,
        "OpenDatabase",
        &[Value::string(name), Value::int(3)], // MSIDBOPEN_CREATE
    )?;

    let schema_tables_val = interp.get_attr(&schema, "tables")?;
    let schema_tables = interp.collect_iterable(&schema_tables_val)?;
    for tbl in schema_tables {
        call_method(interp, &tbl, "create", std::slice::from_ref(&db))?;
    }

    let val_records = interp.get_attr(&schema, "_Validation_records")?;
    add_data_inner(interp, &db, "_Validation", &val_records)?;

    {
        let si = call_method(interp, &db, "GetSummaryInformation", &[Value::int(20)])?;
        call_method(
            interp,
            &si,
            "SetProperty",
            &[Value::int(2), Value::string("Installation Database")], // PID_TITLE
        )?;
        call_method(
            interp,
            &si,
            "SetProperty",
            &[Value::int(3), product_name.clone()], // PID_SUBJECT
        )?;
        call_method(
            interp,
            &si,
            "SetProperty",
            &[Value::int(4), manufacturer.clone()], // PID_AUTHOR
        )?;
        let template = if is_amd64(interp) {
            "x64;1033"
        } else {
            "Intel;1033"
        };
        call_method(
            interp,
            &si,
            "SetProperty",
            &[Value::int(7), Value::string(template)], // PID_TEMPLATE
        )?;
        let rev = gen_uuid_str(interp)?;
        call_method(
            interp,
            &si,
            "SetProperty",
            &[Value::int(9), Value::string(rev)], // PID_REVNUMBER
        )?;
        call_method(
            interp,
            &si,
            "SetProperty",
            &[Value::int(15), Value::int(2)], // PID_WORDCOUNT
        )?;
        call_method(
            interp,
            &si,
            "SetProperty",
            &[Value::int(14), Value::int(200)], // PID_PAGECOUNT
        )?;
        call_method(
            interp,
            &si,
            "SetProperty",
            &[Value::int(18), Value::string("Python MSI Library")], // PID_APPNAME
        )?;
        call_method(interp, &si, "Persist", &[])?;
        // `si` drops here and releases the SummaryInformation handle before returning `db`.
    }

    let props = Value::list(vec![
        Value::tuple(vec![Value::string("ProductName"), product_name]),
        Value::tuple(vec![
            Value::string("ProductCode"),
            Value::string(product_code),
        ]),
        Value::tuple(vec![Value::string("ProductVersion"), product_version]),
        Value::tuple(vec![Value::string("Manufacturer"), manufacturer]),
        Value::tuple(vec![
            Value::string("ProductLanguage"),
            Value::string("1033"),
        ]),
    ]);
    add_data_inner(interp, &db, "Property", &props)?;
    call_method(interp, &db, "Commit", &[])?;
    Ok(db)
}

fn add_tables_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_ADD_TABLES, args)?;
    let db = b.take_or_none(0);
    let module = b.take_or_none(1);
    let tables_val = interp.get_attr(&module, "tables")?;
    let tables = interp.collect_iterable(&tables_val)?;
    for tbl_val in tables {
        let tbl_name = require_str(&tbl_val, "add_tables")?.to_string();
        let data = interp.get_attr(&module, &tbl_name)?;
        add_data_inner(interp, &db, &tbl_name, &data)?;
    }
    Ok(Value::none())
}

// ── Table ────────────────────────────────────────────────────────────────────

fn table_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_TABLE_INIT, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or_none(1);
    interp.assign_attr(this.clone(), "name", name)?;
    interp.assign_attr(this, "fields", Value::list(Vec::new()))?;
    Ok(Value::none())
}

fn table_add_field(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_TABLE_ADD_FIELD, args)?;
    let this = b.take_or_none(0);
    let index = b.take_or_none(1);
    let name = b.take_or_none(2);
    let ftype = b.take_or_none(3);
    let fields = interp.get_attr(&this, "fields")?;
    call_method(
        interp,
        &fields,
        "append",
        &[Value::tuple(vec![index, name, ftype])],
    )?;
    Ok(Value::none())
}

fn table_sql(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_TABLE_SQL, args)?;
    let this = b.take_or_none(0);
    let tname_val = interp.get_attr(&this, "name")?;
    let tname = require_str(&tname_val, "Table.sql")?.to_string();
    let fields_val = interp.get_attr(&this, "fields")?;
    call_method(interp, &fields_val, "sort", &[])?;
    let items = interp.collect_iterable(&fields_val)?;

    let mut slots: Vec<String> = vec![String::new(); items.len()];
    let mut keys: Vec<String> = Vec::new();

    for item in items {
        let parts = interp.collect_iterable(&item)?;
        if parts.len() != 3 {
            return Err(PyError::named(
                "ValueError",
                "Table field entry must be a 3-tuple (index, name, type)".to_string(),
            ));
        }
        let raw_idx = require_i64(&parts[0], "Table.sql")?;
        let col_name = require_str(&parts[1], "Table.sql")?;
        let ftype = require_i64(&parts[2], "Table.sql")?;

        let idx = (raw_idx - 1) as usize;
        let unk = ftype & !KNOWNBITS;
        if unk != 0 {
            let _ = builtin(
                interp,
                "print",
                &[Value::string(format!(
                    "{tname}.{col_name} unknown bits {unk:x}"
                ))],
            );
        }
        let size = ftype & DATASIZEMASK;
        let dtype = ftype & TYPEMASK;
        let sql_type = if dtype == TYPE_STRING {
            if size != 0 {
                format!("CHAR({size})")
            } else {
                "CHAR".to_string()
            }
        } else if dtype == TYPE_SHORT {
            if size != 2 {
                return Err(PyError::named(
                    "AssertionError",
                    format!("SHORT column {tname}.{col_name} expected size 2, got {size}"),
                ));
            }
            "SHORT".to_string()
        } else if dtype == TYPE_LONG {
            if size != 4 {
                return Err(PyError::named(
                    "AssertionError",
                    format!("LONG column {tname}.{col_name} expected size 4, got {size}"),
                ));
            }
            "LONG".to_string()
        } else if dtype == TYPE_BINARY {
            if size != 0 {
                return Err(PyError::named(
                    "AssertionError",
                    format!("OBJECT column {tname}.{col_name} expected size 0, got {size}"),
                ));
            }
            "OBJECT".to_string()
        } else {
            let _ = builtin(
                interp,
                "print",
                &[Value::string(format!(
                    "{tname}.{col_name}unknown integer type {size}"
                ))],
            );
            "unknown".to_string()
        };

        let mut flags = if (ftype & TYPE_NULLABLE) != 0 {
            String::new()
        } else {
            " NOT NULL".to_string()
        };
        if (ftype & TYPE_LOCALIZABLE) != 0 {
            flags.push_str(" LOCALIZABLE");
        }
        if idx >= slots.len() {
            return Err(PyError::named(
                "IndexError",
                "list assignment index out of range".to_string(),
            ));
        }
        slots[idx] = format!("`{col_name}` {sql_type}{flags}");
        if (ftype & TYPE_KEY) != 0 {
            keys.push(format!("`{col_name}`"));
        }
    }

    Ok(Value::string(format!(
        "CREATE TABLE {tname} ({} PRIMARY KEY {})",
        slots.join(", "),
        keys.join(", ")
    )))
}

fn table_create(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_TABLE_CREATE, args)?;
    let this = b.take_or_none(0);
    let db = b.take_or_none(1);
    let sql = call_method(interp, &this, "sql", &[])?;
    let view = call_method(interp, &db, "OpenView", &[sql])?;
    call_method(interp, &view, "Execute", &[Value::none()])?;
    call_method(interp, &view, "Close", &[])?;
    Ok(Value::none())
}

// ── Binary ───────────────────────────────────────────────────────────────────

fn binary_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_BINARY_INIT, args)?;
    let this = b.take_or_none(0);
    let fname = b.take_or_none(1);
    interp.assign_attr(this, "name", fname)?;
    Ok(Value::none())
}

fn binary_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_BINARY_REPR, args)?;
    let this = b.take_or_none(0);
    let name_val = interp.get_attr(&this, "name")?;
    let name = require_str(&name_val, "Binary.__repr__")?;
    Ok(Value::string(format!(
        "msilib.Binary(os.path.join(dirname,\"{name}\"))"
    )))
}

// ── CAB ──────────────────────────────────────────────────────────────────────

fn cab_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CAB_INIT, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or_none(1);
    let filenames = builtin(interp, "set", &[])?;
    interp.assign_attr(this.clone(), "name", name)?;
    interp.assign_attr(this.clone(), "files", Value::list(Vec::new()))?;
    interp.assign_attr(this.clone(), "filenames", filenames)?;
    interp.assign_attr(this, "index", Value::int(0))?;
    Ok(Value::none())
}

fn cab_gen_id(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CAB_GEN_ID, args)?;
    let this = b.take_or_none(0);
    let file_val = b.take_or_none(1);
    let file = require_str(&file_val, "CAB.gen_id")?;
    let base = make_id_str(file)?;
    let filenames = interp.get_attr(&this, "filenames")?;
    let mut logical = base.clone();
    let mut pos: i64 = 1;
    while contains(interp, &filenames, &Value::string(&logical))? {
        logical = format!("{base}.{pos}");
        pos += 1;
    }
    let val = Value::string(&logical);
    call_method(interp, &filenames, "add", std::slice::from_ref(&val))?;
    Ok(val)
}

fn cab_append(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CAB_APPEND, args)?;
    let this = b.take_or_none(0);
    let full_val = b.take_or_none(1);
    let file_val = b.take_or_none(2);
    let mut logical_val = b.take_or_none(3);

    if let Some(full_str) = full_val.as_str()
        && Path::new(full_str).is_dir()
    {
        return Ok(Value::none());
    }
    if !truthy(interp, &logical_val)? {
        logical_val = call_method(interp, &this, "gen_id", &[file_val])?;
    }
    let cur_idx = require_i64(&interp.get_attr(&this, "index")?, "CAB.append")?;
    let new_idx = Value::int(cur_idx + 1);
    interp.assign_attr(this.clone(), "index", new_idx.clone())?;
    let files = interp.get_attr(&this, "files")?;
    call_method(
        interp,
        &files,
        "append",
        &[Value::tuple(vec![full_val, logical_val.clone()])],
    )?;
    Ok(Value::tuple(vec![new_idx, logical_val]))
}

fn cab_commit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CAB_COMMIT, args)?;
    let this = b.take_or_none(0);
    let db = b.take_or_none(1);

    let tempfile_mod = interp.load_module("tempfile")?;
    let filename_val = call_method(interp, &tempfile_mod, "mktemp", &[])?;
    let filename = require_str(&filename_val, "CAB.commit")?.to_string();

    let files = interp.get_attr(&this, "files")?;
    let msi = msi_mod(interp)?;
    call_method(interp, &msi, "FCICreate", &[filename_val, files])?;

    let name_val = interp.get_attr(&this, "name")?;
    let cab_name = require_str(&name_val, "CAB.commit")?.to_string();
    let index_val = interp.get_attr(&this, "index")?;
    let media_rows = Value::list(vec![Value::tuple(vec![
        Value::int(1),
        index_val,
        Value::none(),
        Value::string(format!("#{cab_name}")),
        Value::none(),
        Value::none(),
    ])]);
    add_data_inner(interp, &db, "Media", &media_rows)?;
    add_stream_inner(interp, &db, &cab_name, &filename)?;
    let _ = std::fs::remove_file(&filename);
    call_method(interp, &db, "Commit", &[])?;
    Ok(Value::none())
}

// ── Directory ────────────────────────────────────────────────────────────────

fn dir_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIR_INIT, args)?;
    let this = b.take_or_none(0);
    let db = b.take_or_none(1);
    let cab = b.take_or_none(2);
    let basedir = b.take_or_none(3);
    let physical = b.take_or_none(4);
    let logical_in_val = b.take_or_none(5);
    let logical_in = require_str(&logical_in_val, "Directory.__init__")?;
    let default = b.take_or_none(6);
    let componentflags = b.take_or_none(7);

    let base_logical = make_id_str(logical_in)?;
    let dirs_set = msilib_attr(interp, "_directories")?;
    let mut logical = base_logical.clone();
    let mut index: i64 = 1;
    while contains(interp, &dirs_set, &Value::string(&logical))? {
        logical = format!("{base_logical}{index}");
        index += 1;
    }
    let logical_val = Value::string(&logical);
    call_method(interp, &dirs_set, "add", std::slice::from_ref(&logical_val))?;

    let short_names = builtin(interp, "set", &[])?;
    let ids = builtin(interp, "set", &[])?;
    let keyfiles = Value::dict(PyDict::default());

    let (absolute, blogical) = if truthy(interp, &basedir)? {
        let os_mod = interp.load_module("os")?;
        let os_path = interp.get_attr(&os_mod, "path")?;
        let base_abs = interp.get_attr(&basedir, "absolute")?;
        let joined = call_method(interp, &os_path, "join", &[base_abs, physical.clone()])?;
        let bl = interp.get_attr(&basedir, "logical")?;
        (joined, bl)
    } else {
        (physical.clone(), Value::none())
    };

    interp.assign_attr(this.clone(), "db", db.clone())?;
    interp.assign_attr(this.clone(), "cab", cab)?;
    interp.assign_attr(this.clone(), "basedir", basedir)?;
    interp.assign_attr(this.clone(), "physical", physical)?;
    interp.assign_attr(this.clone(), "logical", logical_val.clone())?;
    interp.assign_attr(this.clone(), "component", Value::none())?;
    interp.assign_attr(this.clone(), "short_names", short_names)?;
    interp.assign_attr(this.clone(), "ids", ids)?;
    interp.assign_attr(this.clone(), "keyfiles", keyfiles)?;
    interp.assign_attr(this.clone(), "componentflags", componentflags)?;
    interp.assign_attr(this, "absolute", absolute)?;

    let row = Value::list(vec![Value::tuple(vec![logical_val, blogical, default])]);
    add_data_inner(interp, &db, "Directory", &row)?;
    Ok(Value::none())
}

fn dir_start_component(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIR_START_COMPONENT, args)?;
    let this = b.take_or_none(0);
    let mut component = b.take_or_none(1);
    let mut feature = b.take_or_none(2);
    let mut flags = b.take_or_none(3);
    let keyfile = b.take_or_none(4);
    let uuid_opt = b.take_or_none(5);

    if flags.is_none() {
        flags = interp.get_attr(&this, "componentflags")?;
    }
    let uuid_val = if uuid_opt.is_none() {
        Value::string(gen_uuid_str(interp)?)
    } else {
        let s = require_str(&uuid_opt, "Directory.start_component")?;
        Value::string(s.to_ascii_uppercase())
    };
    let logical = interp.get_attr(&this, "logical")?;
    if component.is_none() {
        component = logical.clone();
    }
    interp.assign_attr(this.clone(), "component", component.clone())?;

    if is_amd64(interp) {
        flags = interp.eval_binary(flags, BinaryOp::BitOr, Value::int(256))?;
    }

    let keyid = if truthy(interp, &keyfile)? {
        let cab = interp.get_attr(&this, "cab")?;
        let kid = call_method(interp, &cab, "gen_id", std::slice::from_ref(&keyfile))?;
        let keyfiles = interp.get_attr(&this, "keyfiles")?;
        call_method(interp, &keyfiles, "__setitem__", &[keyfile, kid.clone()])?;
        kid
    } else {
        Value::none()
    };

    let db = interp.get_attr(&this, "db")?;
    let comp_row = Value::list(vec![Value::tuple(vec![
        component.clone(),
        uuid_val,
        logical,
        flags,
        Value::none(),
        keyid,
    ])]);
    add_data_inner(interp, &db, "Component", &comp_row)?;

    if feature.is_none() {
        feature = msilib_attr(interp, "current_feature")?;
    }
    let feat_id = interp.get_attr(&feature, "id")?;
    let fc_row = Value::list(vec![Value::tuple(vec![feat_id, component])]);
    add_data_inner(interp, &db, "FeatureComponents", &fc_row)?;
    Ok(Value::none())
}

fn dir_make_short(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIR_MAKE_SHORT, args)?;
    let this = b.take_or_none(0);
    let oldfile_val = b.take_or_none(1);
    let oldfile = require_str(&oldfile_val, "Directory.make_short")?;
    let short_names = interp.get_attr(&this, "short_names")?;

    let replaced = oldfile.replace('+', "_");
    let stripped: String = replaced
        .chars()
        .filter(|&c| {
            !matches!(
                c,
                ' ' | '"' | '/' | '\\' | '[' | ']' | ':' | ';' | '=' | ','
            )
        })
        .collect();
    let parts: Vec<&str> = stripped.split('.').collect();
    let (mut prefix, mut suffix): (String, Option<String>) = if parts.len() > 1 {
        let p = parts[..parts.len() - 1].concat().to_ascii_uppercase();
        let s = parts[parts.len() - 1].to_ascii_uppercase();
        if p.is_empty() {
            (s, None)
        } else {
            (p, Some(s))
        }
    } else {
        (stripped.to_ascii_uppercase(), None)
    };

    let candidate: Option<String> = if parts.len() < 3
        && prefix.chars().count() <= 8
        && stripped == oldfile
        && suffix.as_ref().is_none_or(|s| s.chars().count() <= 3)
    {
        Some(match &suffix {
            Some(s) => format!("{prefix}.{s}"),
            None => prefix.clone(),
        })
    } else {
        None
    };

    let final_name = match candidate {
        Some(cand) if !contains(interp, &short_names, &Value::string(&cand))? => cand,
        _ => {
            prefix = prefix.chars().take(6).collect();
            if let Some(s) = suffix.as_mut() {
                *s = s.chars().take(3).collect();
            }
            let mut pos: u32 = 1;
            loop {
                let cand = match &suffix {
                    Some(s) => format!("{prefix}~{pos}.{s}"),
                    None => format!("{prefix}~{pos}"),
                };
                if !contains(interp, &short_names, &Value::string(&cand))? {
                    break cand;
                }
                pos += 1;
                if pos >= 10_000 {
                    return Err(PyError::named(
                        "AssertionError",
                        "short name counter overflow".to_string(),
                    ));
                }
                if matches!(pos, 10 | 100 | 1000) {
                    prefix.pop();
                }
            }
        }
    };

    let val = Value::string(&final_name);
    call_method(interp, &short_names, "add", std::slice::from_ref(&val))?;
    Ok(val)
}

fn dir_add_file(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIR_ADD_FILE, args)?;
    let this_val = b.take_or_none(0);
    let this = &this_val;
    let file_arg = b.take_or_none(1);
    let src_arg = b.take_or_none(2);
    let version = b.take_or_none(3);
    let language = b.take_or_none(4);

    let comp = interp.get_attr(this, "component")?;
    if !truthy(interp, &comp)? {
        let logical = interp.get_attr(this, "logical")?;
        let cur_feat = msilib_attr(interp, "current_feature")?;
        call_method(
            interp,
            this,
            "start_component",
            &[logical, cur_feat, Value::int(0)],
        )?;
    }

    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let (file_val, src_val) = if !truthy(interp, &src_arg)? {
        let base = call_method(
            interp,
            &os_path,
            "basename",
            std::slice::from_ref(&file_arg),
        )?;
        (base, file_arg)
    } else {
        (file_arg, src_arg)
    };
    let file_str = require_str(&file_val, "Directory.add_file")?.to_string();

    let dir_abs = interp.get_attr(this, "absolute")?;
    let absolute_val = call_method(interp, &os_path, "join", &[dir_abs, src_val])?;
    let absolute_str = require_str(&absolute_val, "Directory.add_file")?.to_string();

    let keyfiles = interp.get_attr(this, "keyfiles")?;
    let logical_hint = if contains(interp, &keyfiles, &file_val)? {
        interp.eval_index(&keyfiles, file_val.clone())?
    } else {
        Value::none()
    };

    let cab = interp.get_attr(this, "cab")?;
    let appended = call_method(
        interp,
        &cab,
        "append",
        &[absolute_val.clone(), file_val.clone(), logical_hint],
    )?;
    let pair = interp.collect_iterable(&appended)?;
    if pair.len() != 2 {
        return Err(PyError::named(
            "TypeError",
            "cannot unpack non-iterable NoneType object".to_string(),
        ));
    }
    let sequence = pair[0].clone();
    let logical = pair[1].clone();
    let logical_str = require_str(&logical, "Directory.add_file")?.to_string();

    let ids = interp.get_attr(this, "ids")?;
    if contains(interp, &ids, &logical)? {
        return Err(PyError::named(
            "AssertionError",
            format!("duplicate file id {logical_str}"),
        ));
    }
    call_method(interp, &ids, "add", std::slice::from_ref(&logical))?;

    let short_val = call_method(interp, this, "make_short", &[file_val])?;
    let short_str = require_str(&short_val, "Directory.add_file")?.to_string();
    let full = format!("{short_str}|{file_str}");

    let meta = std::fs::metadata(&absolute_str)
        .map_err(|e| PyError::from_io_error(&e, Some(&absolute_str)))?;
    let filesize = Value::int(meta.len() as i64);
    let attributes = Value::int(512);

    let db = interp.get_attr(this, "db")?;
    let component = interp.get_attr(this, "component")?;
    let file_row = Value::list(vec![Value::tuple(vec![
        logical.clone(),
        component.clone(),
        Value::string(full),
        filesize,
        version,
        language,
        attributes,
        sequence,
    ])]);
    add_data_inner(interp, &db, "File", &file_row)?;

    if file_str.ends_with(".py") {
        let dir_logical = interp.get_attr(this, "logical")?;
        let rm_rows = Value::list(vec![
            Value::tuple(vec![
                Value::string(format!("{logical_str}c")),
                component.clone(),
                Value::string(format!("{short_str}C|{file_str}c")),
                dir_logical.clone(),
                Value::int(2),
            ]),
            Value::tuple(vec![
                Value::string(format!("{logical_str}o")),
                component,
                Value::string(format!("{short_str}O|{file_str}o")),
                dir_logical,
                Value::int(2),
            ]),
        ]);
        add_data_inner(interp, &db, "RemoveFile", &rm_rows)?;
    }

    Ok(logical)
}

fn dir_glob(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIR_GLOB, args)?;
    let this_val = b.take_or_none(0);
    let this = &this_val;
    let pattern_val = b.take_or_none(1);
    let pattern = require_str(&pattern_val, "Directory.glob")?.to_string();
    let exclude = b.take_or_none(2);

    let abs_val = interp.get_attr(this, "absolute")?;
    let os_mod = interp.load_module("os")?;
    let raw_files = match call_method(interp, &os_mod, "listdir", &[abs_val]) {
        Ok(list) => interp.collect_iterable(&list)?,
        Err(_) => return Ok(Value::list(Vec::new())),
    };

    let filtered_input: Vec<Value> = if !pattern.starts_with('.') {
        raw_files
            .into_iter()
            .filter(|f| f.as_str().is_none_or(|s| !s.starts_with('.')))
            .collect()
    } else {
        raw_files
    };

    let fnmatch_mod = interp.load_module("fnmatch")?;
    let matched_val = call_method(
        interp,
        &fnmatch_mod,
        "filter",
        &[Value::list(filtered_input), pattern_val],
    )?;
    let matched = interp.collect_iterable(&matched_val)?;
    let has_exclude = truthy(interp, &exclude)?;

    for f in &matched {
        if has_exclude && contains(interp, &exclude, f)? {
            continue;
        }
        call_method(interp, this, "add_file", std::slice::from_ref(f))?;
    }
    Ok(Value::list(matched))
}

fn dir_remove_pyc(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIR_REMOVE_PYC, args)?;
    let this_val = b.take_or_none(0);
    let this = &this_val;
    let db = interp.get_attr(this, "db")?;
    let component_val = interp.get_attr(this, "component")?;
    let comp_str = require_str(&component_val, "Directory.remove_pyc")?.to_string();
    let logical = interp.get_attr(this, "logical")?;
    let row = Value::list(vec![Value::tuple(vec![
        Value::string(format!("{comp_str}c")),
        component_val,
        Value::string("*.pyc"),
        logical,
        Value::int(2),
    ])]);
    add_data_inner(interp, &db, "RemoveFile", &row)?;
    Ok(Value::none())
}

// ── Feature ──────────────────────────────────────────────────────────────────

fn feature_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FEATURE_INIT, args)?;
    let this = b.take_or_none(0);
    let db = b.take_or_none(1);
    let id = b.take_or_none(2);
    let title = b.take_or_none(3);
    let desc = b.take_or_none(4);
    let display = b.take_or_none(5);
    let level = b.take_or(6, || Value::int(1));
    let parent_arg = b.take_or_none(7);
    let directory = b.take_or_none(8);
    let attributes = b.take_or(9, || Value::int(0));

    interp.assign_attr(this, "id", id.clone())?;
    let parent = if truthy(interp, &parent_arg)? {
        interp.get_attr(&parent_arg, "id")?
    } else {
        parent_arg
    };
    let row = Value::list(vec![Value::tuple(vec![
        id, parent, title, desc, display, level, directory, attributes,
    ])]);
    add_data_inner(interp, &db, "Feature", &row)?;
    Ok(Value::none())
}

fn feature_set_current(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_FEATURE_SET_CURRENT, args)?;
    let this = b.take_or_none(0);
    let m = msilib_mod(interp)?;
    interp.assign_attr(m, "current_feature", this)?;
    Ok(Value::none())
}

// ── Control / RadioButtonGroup / Dialog ──────────────────────────────────────

fn control_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CONTROL_INIT, args)?;
    let this = b.take_or_none(0);
    let dlg = b.take_or_none(1);
    let name = b.take_or_none(2);
    interp.assign_attr(this.clone(), "dlg", dlg)?;
    interp.assign_attr(this, "name", name)?;
    Ok(Value::none())
}

fn control_event(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CONTROL_EVENT, args)?;
    let this_val = b.take_or_none(0);
    let this = &this_val;
    let event = b.take_or_none(1);
    let argument = b.take_or_none(2);
    let condition = b.take_or(3, || Value::string("1"));
    let ordering = b.take_or_none(4);

    let dlg = interp.get_attr(this, "dlg")?;
    let db = interp.get_attr(&dlg, "db")?;
    let dlg_name = interp.get_attr(&dlg, "name")?;
    let ctrl_name = interp.get_attr(this, "name")?;
    let row = Value::list(vec![Value::tuple(vec![
        dlg_name, ctrl_name, event, argument, condition, ordering,
    ])]);
    add_data_inner(interp, &db, "ControlEvent", &row)?;
    Ok(Value::none())
}

fn control_mapping(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CONTROL_MAPPING, args)?;
    let this_val = b.take_or_none(0);
    let this = &this_val;
    let event = b.take_or_none(1);
    let attribute = b.take_or_none(2);

    let dlg = interp.get_attr(this, "dlg")?;
    let db = interp.get_attr(&dlg, "db")?;
    let dlg_name = interp.get_attr(&dlg, "name")?;
    let ctrl_name = interp.get_attr(this, "name")?;
    let row = Value::list(vec![Value::tuple(vec![
        dlg_name, ctrl_name, event, attribute,
    ])]);
    add_data_inner(interp, &db, "EventMapping", &row)?;
    Ok(Value::none())
}

fn control_condition(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CONTROL_CONDITION, args)?;
    let this_val = b.take_or_none(0);
    let this = &this_val;
    let action = b.take_or_none(1);
    let condition = b.take_or_none(2);

    let dlg = interp.get_attr(this, "dlg")?;
    let db = interp.get_attr(&dlg, "db")?;
    let dlg_name = interp.get_attr(&dlg, "name")?;
    let ctrl_name = interp.get_attr(this, "name")?;
    let row = Value::list(vec![Value::tuple(vec![
        dlg_name, ctrl_name, action, condition,
    ])]);
    add_data_inner(interp, &db, "ControlCondition", &row)?;
    Ok(Value::none())
}

fn radio_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_RADIO_INIT, args)?;
    let this = b.take_or_none(0);
    let dlg = b.take_or_none(1);
    let name = b.take_or_none(2);
    let property = b.take_or_none(3);
    interp.assign_attr(this.clone(), "dlg", dlg)?;
    interp.assign_attr(this.clone(), "name", name)?;
    interp.assign_attr(this.clone(), "property", property)?;
    interp.assign_attr(this, "index", Value::int(1))?;
    Ok(Value::none())
}

fn radio_add(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_RADIO_ADD, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or_none(1);
    let x = b.take_or_none(2);
    let y = b.take_or_none(3);
    let w = b.take_or_none(4);
    let h = b.take_or_none(5);
    let text = b.take_or_none(6);
    let val_opt = b.take_or_none(7);
    let value = if val_opt.is_none() { name } else { val_opt };

    let dlg = interp.get_attr(&this, "dlg")?;
    let db = interp.get_attr(&dlg, "db")?;
    let prop = interp.get_attr(&this, "property")?;
    let idx_val = interp.get_attr(&this, "index")?;
    let idx = require_i64(&idx_val, "RadioButtonGroup.add")?;

    let row = Value::list(vec![Value::tuple(vec![
        prop,
        idx_val,
        value,
        x,
        y,
        w,
        h,
        text,
        Value::none(),
    ])]);
    add_data_inner(interp, &db, "RadioButton", &row)?;
    interp.assign_attr(this, "index", Value::int(idx + 1))?;
    Ok(Value::none())
}

fn dialog_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIALOG_INIT, args)?;
    let this = b.take_or_none(0);
    let db = b.take_or_none(1);
    let name = b.take_or_none(2);
    let x = b.take_or_none(3);
    let y = b.take_or_none(4);
    let w = b.take_or_none(5);
    let h = b.take_or_none(6);
    let attr = b.take_or_none(7);
    let title = b.take_or_none(8);
    let first = b.take_or_none(9);
    let default = b.take_or_none(10);
    let cancel = b.take_or_none(11);

    interp.assign_attr(this.clone(), "db", db.clone())?;
    interp.assign_attr(this.clone(), "name", name.clone())?;
    interp.assign_attr(this.clone(), "x", x.clone())?;
    interp.assign_attr(this.clone(), "y", y.clone())?;
    interp.assign_attr(this.clone(), "w", w.clone())?;
    interp.assign_attr(this, "h", h.clone())?;

    let row = Value::list(vec![Value::tuple(vec![
        name, x, y, w, h, attr, title, first, default, cancel,
    ])]);
    add_data_inner(interp, &db, "Dialog", &row)?;
    Ok(Value::none())
}

#[allow(clippy::too_many_arguments)]
fn dialog_control_inner(
    interp: &mut Interpreter,
    this: &Value,
    name: Value,
    ctype: Value,
    x: Value,
    y: Value,
    w: Value,
    h: Value,
    attr: Value,
    prop: Value,
    text: Value,
    next: Value,
    help: Value,
) -> Result<Value> {
    let db = interp.get_attr(this, "db")?;
    let dlg_name = interp.get_attr(this, "name")?;
    let row = Value::list(vec![Value::tuple(vec![
        dlg_name,
        name.clone(),
        ctype,
        x,
        y,
        w,
        h,
        attr,
        prop,
        text,
        next,
        help,
    ])]);
    add_data_inner(interp, &db, "Control", &row)?;
    let ctrl_cls = msilib_attr(interp, "Control")?;
    call_pos(interp, ctrl_cls, &[this.clone(), name])
}

fn dialog_control(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIALOG_CONTROL, args)?;
    let this = b.take_or_none(0);
    dialog_control_inner(
        interp,
        &this,
        b.take_or_none(1),
        b.take_or_none(2),
        b.take_or_none(3),
        b.take_or_none(4),
        b.take_or_none(5),
        b.take_or_none(6),
        b.take_or_none(7),
        b.take_or_none(8),
        b.take_or_none(9),
        b.take_or_none(10),
        b.take_or_none(11),
    )
}

fn dialog_text(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIALOG_TEXT, args)?;
    let this = b.take_or_none(0);
    dialog_control_inner(
        interp,
        &this,
        b.take_or_none(1),
        Value::string("Text"),
        b.take_or_none(2),
        b.take_or_none(3),
        b.take_or_none(4),
        b.take_or_none(5),
        b.take_or_none(6),
        Value::none(),
        b.take_or_none(7),
        Value::none(),
        Value::none(),
    )
}

fn dialog_bitmap(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIALOG_BITMAP, args)?;
    let this = b.take_or_none(0);
    dialog_control_inner(
        interp,
        &this,
        b.take_or_none(1),
        Value::string("Bitmap"),
        b.take_or_none(2),
        b.take_or_none(3),
        b.take_or_none(4),
        b.take_or_none(5),
        Value::int(1),
        Value::none(),
        b.take_or_none(6),
        Value::none(),
        Value::none(),
    )
}

fn dialog_line(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIALOG_LINE, args)?;
    let this = b.take_or_none(0);
    dialog_control_inner(
        interp,
        &this,
        b.take_or_none(1),
        Value::string("Line"),
        b.take_or_none(2),
        b.take_or_none(3),
        b.take_or_none(4),
        b.take_or_none(5),
        Value::int(1),
        Value::none(),
        Value::none(),
        Value::none(),
        Value::none(),
    )
}

fn dialog_pushbutton(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIALOG_PUSHBUTTON, args)?;
    let this = b.take_or_none(0);
    dialog_control_inner(
        interp,
        &this,
        b.take_or_none(1),
        Value::string("PushButton"),
        b.take_or_none(2),
        b.take_or_none(3),
        b.take_or_none(4),
        b.take_or_none(5),
        b.take_or_none(6),
        Value::none(),
        b.take_or_none(7),
        b.take_or_none(8),
        Value::none(),
    )
}

fn dialog_radiogroup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIALOG_RADIOGROUP, args)?;
    let this_val = b.take_or_none(0);
    let this = &this_val;
    let name = b.take_or_none(1);
    let x = b.take_or_none(2);
    let y = b.take_or_none(3);
    let w = b.take_or_none(4);
    let h = b.take_or_none(5);
    let attr = b.take_or_none(6);
    let prop = b.take_or_none(7);
    let text = b.take_or_none(8);
    let next = b.take_or_none(9);

    let db = interp.get_attr(this, "db")?;
    let dlg_name = interp.get_attr(this, "name")?;
    let row = Value::list(vec![Value::tuple(vec![
        dlg_name,
        name.clone(),
        Value::string("RadioButtonGroup"),
        x,
        y,
        w,
        h,
        attr,
        prop.clone(),
        text,
        next,
        Value::none(),
    ])]);
    add_data_inner(interp, &db, "Control", &row)?;
    let rg_cls = msilib_attr(interp, "RadioButtonGroup")?;
    call_pos(interp, rg_cls, &[this.clone(), name, prop])
}

fn dialog_checkbox(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_DIALOG_CHECKBOX, args)?;
    let this = b.take_or_none(0);
    dialog_control_inner(
        interp,
        &this,
        b.take_or_none(1),
        Value::string("CheckBox"),
        b.take_or_none(2),
        b.take_or_none(3),
        b.take_or_none(4),
        b.take_or_none(5),
        b.take_or_none(6),
        b.take_or_none(7),
        b.take_or_none(8),
        b.take_or_none(9),
        Value::none(),
    )
}

// ── Module post-load initialization ──────────────────────────────────────────

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Emit PEP 594 DeprecationWarning matching CPython 3.12.3
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_warn = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("'msilib' is deprecated and slated for removal in Python 3.13"),
            dep_warn,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    let msi = interp.load_module("_msi")?;
    let fnmatch_mod = interp.load_module("fnmatch")?;
    let os_mod = interp.load_module("os")?;
    let re_mod = interp.load_module("re")?;
    let string_mod = interp.load_module("string")?;
    let sys_mod = interp.load_module("sys")?;
    let dirs_set = builtin(interp, "set", &[])?;

    let mut reexports = Vec::with_capacity(MSI_REEXPORTS.len());
    for &name in MSI_REEXPORTS {
        if let Ok(val) = interp.get_attr(&msi, name) {
            reexports.push((name.to_string(), val));
        }
    }

    let amd64 = cfg!(target_arch = "x86_64");

    let mut m = module.borrow_mut();
    for (name, val) in reexports {
        m.insert_attr(name, val);
    }
    m.insert_attr("fnmatch".to_string(), fnmatch_mod);
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("string".to_string(), string_mod);
    m.insert_attr("sys".to_string(), sys_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr("AMD64".to_string(), Value::bool_(amd64));
    m.insert_attr("Win64".to_string(), Value::bool_(amd64));
    m.insert_attr("_directories".to_string(), dirs_set);
    Ok(())
}

// ── Public `msilib` module definition ────────────────────────────────────────

pyrust_module! {
    constants {
        "__doc__" => Value::none(),
        "__package__" => Value::string("msilib"),
        "__path__" => Value::list(Vec::new()),

        "datasizemask" => Value::int(DATASIZEMASK),
        "type_valid" => Value::int(TYPE_VALID),
        "type_localizable" => Value::int(TYPE_LOCALIZABLE),
        "typemask" => Value::int(TYPEMASK),
        "type_long" => Value::int(TYPE_LONG),
        "type_short" => Value::int(TYPE_SHORT),
        "type_string" => Value::int(TYPE_STRING),
        "type_binary" => Value::int(TYPE_BINARY),
        "type_nullable" => Value::int(TYPE_NULLABLE),
        "type_key" => Value::int(TYPE_KEY),
        "knownbits" => Value::int(KNOWNBITS),
    }

    fn change_sequence(args) -> Result<Value> {
        change_sequence_impl(_interp, args)
    }

    fn add_data(args) -> Result<Value> {
        add_data_impl(_interp, args)
    }

    fn add_stream(args) -> Result<Value> {
        add_stream_impl(_interp, args)
    }

    fn init_database(args) -> Result<Value> {
        init_database_impl(_interp, args)
    }

    fn add_tables(args) -> Result<Value> {
        add_tables_impl(_interp, args)
    }

    fn make_id(args) -> Result<Value> {
        make_id_impl(_interp, args)
    }

    fn gen_uuid(args) -> Result<Value> {
        gen_uuid_impl(_interp, args)
    }

    class _Unspecified {
        fn __init__(args) -> Result<Value> {
            let _ = (_interp, args);
            Ok(Value::none())
        }
    }

    class Table {
        fn __init__(args) -> Result<Value> {
            table_init(_interp, args)
        }

        fn add_field(args) -> Result<Value> {
            table_add_field(_interp, args)
        }

        fn sql(args) -> Result<Value> {
            table_sql(_interp, args)
        }

        fn create(args) -> Result<Value> {
            table_create(_interp, args)
        }
    }

    class Binary {
        fn __init__(args) -> Result<Value> {
            binary_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            binary_repr(_interp, args)
        }
    }

    class CAB {
        fn __init__(args) -> Result<Value> {
            cab_init(_interp, args)
        }

        fn gen_id(args) -> Result<Value> {
            cab_gen_id(_interp, args)
        }

        fn append(args) -> Result<Value> {
            cab_append(_interp, args)
        }

        fn commit(args) -> Result<Value> {
            cab_commit(_interp, args)
        }
    }

    class Directory {
        fn __init__(args) -> Result<Value> {
            dir_init(_interp, args)
        }

        fn start_component(args) -> Result<Value> {
            dir_start_component(_interp, args)
        }

        fn make_short(args) -> Result<Value> {
            dir_make_short(_interp, args)
        }

        fn add_file(args) -> Result<Value> {
            dir_add_file(_interp, args)
        }

        fn glob(args) -> Result<Value> {
            dir_glob(_interp, args)
        }

        fn remove_pyc(args) -> Result<Value> {
            dir_remove_pyc(_interp, args)
        }
    }

    class Feature {
        fn __init__(args) -> Result<Value> {
            feature_init(_interp, args)
        }

        fn set_current(args) -> Result<Value> {
            feature_set_current(_interp, args)
        }
    }

    class Control {
        fn __init__(args) -> Result<Value> {
            control_init(_interp, args)
        }

        fn event(args) -> Result<Value> {
            control_event(_interp, args)
        }

        fn mapping(args) -> Result<Value> {
            control_mapping(_interp, args)
        }

        fn condition(args) -> Result<Value> {
            control_condition(_interp, args)
        }
    }

    class RadioButtonGroup("Control") {
        fn __init__(args) -> Result<Value> {
            radio_init(_interp, args)
        }

        fn add(args) -> Result<Value> {
            radio_add(_interp, args)
        }
    }

    class Dialog {
        fn __init__(args) -> Result<Value> {
            dialog_init(_interp, args)
        }

        fn control(args) -> Result<Value> {
            dialog_control(_interp, args)
        }

        fn text(args) -> Result<Value> {
            dialog_text(_interp, args)
        }

        fn bitmap(args) -> Result<Value> {
            dialog_bitmap(_interp, args)
        }

        fn line(args) -> Result<Value> {
            dialog_line(_interp, args)
        }

        fn pushbutton(args) -> Result<Value> {
            dialog_pushbutton(_interp, args)
        }

        fn radiogroup(args) -> Result<Value> {
            dialog_radiogroup(_interp, args)
        }

        fn checkbox(args) -> Result<Value> {
            dialog_checkbox(_interp, args)
        }
    }
}
