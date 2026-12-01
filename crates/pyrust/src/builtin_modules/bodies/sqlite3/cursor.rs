//! `sqlite3.Cursor` (`Modules/_sqlite/cursor.c`): statement execution,
//! parameter binding and adaptation, column conversion, and row fetching.

use std::cell::{Cell, RefCell};
use std::ffi::{CString, c_char, c_int, c_void};
use std::ptr;
use std::rc::Rc;

use rusqlite::ffi;

use super::args::{self, Clinic, c_int, c_str, str_text, type_error};
use super::connection::{self, Autocommit, ConnInner, Statement};
use super::engine::{
    self, ClassRc, Exc, ModState, SqlValue, call, db_error, db_error_or, sqlite_exc, state,
    with_callbacks,
};
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

pub(super) const PARSE_DECLTYPES: c_int = 1;
pub(super) const PARSE_COLNAMES: c_int = 2;

/// The native part of a `sqlite3.Cursor`.
pub(super) struct CursorInner {
    /// The `sqlite3.Connection` instance.
    connection: Value,
    statement: RefCell<Option<Rc<Statement>>>,
    /// Per-column converters (`None` entries), rebuilt for every step when
    /// the connection has `detect_types`.
    row_cast_map: RefCell<Vec<Value>>,
    description: RefCell<Value>,
    lastrowid: RefCell<Value>,
    rowcount: Cell<i64>,
    arraysize: Cell<c_int>,
    row_factory: RefCell<Value>,
    closed: Cell<bool>,
    locked: Cell<bool>,
}

impl CursorInner {
    fn conn(&self) -> Result<Rc<ConnInner>> {
        connection::initialized(&self.connection)
    }
}

impl Drop for CursorInner {
    fn drop(&mut self) {
        // `cursor_clear`: reset the statement if the cursor was not closed,
        // so a cached statement can be reused.
        if let Some(statement) = self.statement.get_mut().take() {
            statement.reset();
        }
    }
}

/// Native state of a `sqlite3.Cursor` instance.
pub(super) struct CursorState(pub(super) Rc<CursorInner>);

fn cursor_inner(value: &Value) -> Option<Rc<CursorInner>> {
    try_with_native_state::<CursorState, _>(value, |st| Rc::clone(&st.0))
}

fn not_initialized() -> PyError {
    sqlite_exc(Exc::ProgrammingError, "Base Cursor.__init__ not called.")
}

fn recursive_use() -> PyError {
    sqlite_exc(
        Exc::ProgrammingError,
        "Recursive use of cursors not allowed.",
    )
}

/// The cursor behind `value`, initialized or not.
fn initialized(value: &Value) -> Result<Rc<CursorInner>> {
    cursor_inner(value).ok_or_else(not_initialized)
}

/// `check_cursor`.
fn check_cursor(value: &Value) -> Result<(Rc<CursorInner>, Rc<ConnInner>, *mut ffi::sqlite3)> {
    let cur = initialized(value)?;
    if cur.closed.get() {
        return Err(sqlite_exc(
            Exc::ProgrammingError,
            "Cannot operate on a closed cursor.",
        ));
    }
    if cur.locked.get() {
        return Err(recursive_use());
    }
    let conn = cur.conn()?;
    conn.check_thread()?;
    let db = conn.check_open()?;
    Ok((cur, conn, db))
}

/// Restores `locked = false` on every exit path.
struct Lock(Rc<CursorInner>);

impl Lock {
    fn new(cur: &Rc<CursorInner>) -> Self {
        cur.locked.set(true);
        Lock(Rc::clone(cur))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.0.locked.set(false);
    }
}

// ── Construction ─────────────────────────────────────────────────────────────

/// `pysqlite_cursor_init`.
pub(super) fn init(interp: &mut Interpreter, this: &Value, args: &[ExpandedCallArg]) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "Cursor",
        params: &["connection"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let connection = b.req(0);
    let _ = interp;
    if !connection::is_connection(&connection)? {
        return Err(type_error(format!(
            "Cursor() argument 1 must be sqlite3.Connection, not {}",
            value_type_name_str(&connection)
        )));
    }
    install(this, connection)
}

fn install(this: &Value, connection: Value) -> Result<()> {
    if let Some(old) = cursor_inner(this)
        && old.locked.get()
    {
        return Err(recursive_use());
    }
    if let Some(conn) = connection::conn_inner(&connection) {
        conn.check_thread()?;
    }
    let inner = CursorInner {
        connection,
        statement: RefCell::new(None),
        row_cast_map: RefCell::new(Vec::new()),
        description: RefCell::new(Value::none()),
        lastrowid: RefCell::new(Value::none()),
        rowcount: Cell::new(-1),
        arraysize: Cell::new(1),
        row_factory: RefCell::new(Value::none()),
        closed: Cell::new(false),
        locked: Cell::new(false),
    };
    set_native_state(this, CursorState(Rc::new(inner)))
}

/// A new `cursor_type` instance on `connection` (the default factory).
pub(super) fn create(
    interp: &mut Interpreter,
    cursor_type: &ClassRc,
    connection: &Value,
) -> Result<Value> {
    let _ = interp;
    let instance = super::new_instance(cursor_type);
    install(&instance, connection.clone())?;
    Ok(instance)
}

pub(super) fn set_row_factory(cursor: &Value, factory: Value) -> Result<()> {
    match cursor_inner(cursor) {
        Some(cur) => {
            *cur.row_factory.borrow_mut() = factory;
            Ok(())
        }
        // A factory that returned an uninitialized cursor subclass instance.
        None => Err(not_initialized()),
    }
}

// ── Attributes ───────────────────────────────────────────────────────────────

pub(super) fn get_connection(this: &Value) -> Result<Value> {
    Ok(initialized(this)?.connection.clone())
}

pub(super) fn get_description(this: &Value) -> Result<Value> {
    Ok(initialized(this)?.description.borrow().clone())
}

pub(super) fn get_lastrowid(this: &Value) -> Result<Value> {
    Ok(initialized(this)?.lastrowid.borrow().clone())
}

pub(super) fn get_rowcount(this: &Value) -> Result<Value> {
    Ok(Value::int(initialized(this)?.rowcount.get()))
}

pub(super) fn get_arraysize(this: &Value) -> Result<Value> {
    Ok(Value::int(i64::from(initialized(this)?.arraysize.get())))
}

pub(super) fn set_arraysize(interp: &mut Interpreter, this: &Value, value: &Value) -> Result<()> {
    let size = c_int(interp, value)?;
    initialized(this)?.arraysize.set(size);
    Ok(())
}

pub(super) fn get_row_factory(this: &Value) -> Result<Value> {
    Ok(initialized(this)?.row_factory.borrow().clone())
}

pub(super) fn set_row_factory_attr(this: &Value, value: Value) -> Result<()> {
    *initialized(this)?.row_factory.borrow_mut() = value;
    Ok(())
}

// ── Adaptation ───────────────────────────────────────────────────────────────

/// `need_adapt`: exact `int` / `float` / `str` / `bytearray` bind directly
/// unless an adapter was registered for one of those types.
fn need_adapt(value: &Value) -> bool {
    if engine::base_type_adapted() {
        return true;
    }
    match value.kind() {
        ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Float(_) | ValueKind::Str(_) => false,
        ValueKind::BuiltinObject { .. } => {
            pyrust_builtins::bytearray::as_bytearray_snapshot(value).is_none()
        }
        _ => true,
    }
}

/// `bind_param`; `Err` carries either a Python error or an SQLite code.
fn bind_param(
    interp: &mut Interpreter,
    st: *mut ffi::sqlite3_stmt,
    pos: c_int,
    value: &Value,
) -> Result<c_int> {
    let classified = engine::classify(interp, value)?;
    // SAFETY: `st` is a live statement; buffers are copied (TRANSIENT).
    let rc = unsafe {
        match classified {
            SqlValue::Null => ffi::sqlite3_bind_null(st, pos),
            SqlValue::Int(n) => ffi::sqlite3_bind_int64(st, pos, n),
            SqlValue::Float(f) => ffi::sqlite3_bind_double(st, pos, f),
            SqlValue::Text(text) => {
                engine::check_encodable(&text)?;
                let Ok(len) = c_int::try_from(text.len()) else {
                    return Err(PyError::named(
                        "OverflowError",
                        "string longer than INT_MAX bytes".to_string(),
                    ));
                };
                let ptr = if text.is_empty() {
                    c"".as_ptr()
                } else {
                    text.as_ptr().cast::<c_char>()
                };
                ffi::sqlite3_bind_text(st, pos, ptr, len, ffi::SQLITE_TRANSIENT())
            }
            SqlValue::Blob(bytes) => {
                let Ok(len) = c_int::try_from(bytes.len()) else {
                    return Err(PyError::named(
                        "OverflowError",
                        "BLOB longer than INT_MAX bytes".to_string(),
                    ));
                };
                // A NULL pointer would bind NULL instead of an empty blob.
                let ptr = if bytes.is_empty() {
                    ptr::NonNull::<u8>::dangling().as_ptr().cast::<c_void>()
                } else {
                    bytes.as_ptr().cast::<c_void>()
                };
                ffi::sqlite3_bind_blob(st, pos, ptr, len, ffi::SQLITE_TRANSIENT())
            }
            SqlValue::Unsupported(type_name) => {
                return Err(sqlite_exc(
                    Exc::ProgrammingError,
                    format!("Error binding parameter {pos}: type '{type_name}' is not supported"),
                ));
            }
        }
    };
    Ok(rc)
}

/// Adapt (when needed) and bind one parameter.
fn bind_one(
    interp: &mut Interpreter,
    st: *mut ffi::sqlite3_stmt,
    pos: c_int,
    value: Value,
    st_state: &ModState,
) -> Result<()> {
    let adapted = if need_adapt(&value) {
        let proto = Value::py_class(Rc::clone(&st_state.prepare_protocol));
        super::adapters::adapt(interp, &value, &proto, Some(value.clone()))?
    } else {
        value
    };
    let rc = bind_param(interp, st, pos, &adapted)?;
    if rc != ffi::SQLITE_OK {
        // SAFETY: `st` is live.
        let db = unsafe { ffi::sqlite3_db_handle(st) };
        return Err(db_error_or(interp, db, rc));
    }
    Ok(())
}

/// `PySequence_Check` for a parameters object that is not a `dict`.
fn is_sequence(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Str(_)
        | ValueKind::Bytes(_)
        | ValueKind::Tuple(_)
        | ValueKind::List(_)
        | ValueKind::Range { .. }
        | ValueKind::BigRange { .. } => true,
        ValueKind::BuiltinObject { .. } | ValueKind::PyInstance(_) => {
            crate::interpreter::lookup_value_special_method(value, "__getitem__").is_some()
        }
        _ => false,
    }
}

/// Whether `value` is a `dict` or `dict` subclass instance (`PyDict_Check`).
fn dict_kind(value: &Value) -> Option<bool> {
    match value.kind() {
        ValueKind::Dict(_) => Some(true),
        ValueKind::PyInstance(_) => crate::interpreter::builtin_data_backing(value)
            .is_some_and(|b| b.is_dict())
            .then_some(false),
        _ => None,
    }
}

fn warn_named_with_sequence(interp: &mut Interpreter, index: usize, name: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = crate::interpreter::lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".to_string()))?;
    let message = format!(
        "Binding {index} ('{name}') is a named parameter, but you supplied a sequence which \
         requires nameless (qmark) placeholders. Starting with Python 3.14 an \
         sqlite3.ProgrammingError will be raised."
    );
    call(
        interp,
        warn,
        &[Value::string(message), category, Value::int(1)],
    )?;
    Ok(())
}

fn param_name(st: *mut ffi::sqlite3_stmt, index: c_int) -> Option<String> {
    if st.is_null() {
        return None;
    }
    // SAFETY: `st` is live.
    let name = unsafe { ffi::sqlite3_bind_parameter_name(st, index) };
    (!name.is_null()).then(|| engine::cstr_lossy(name).into_owned())
}

/// `bind_parameters`.
fn bind_parameters(interp: &mut Interpreter, statement: &Statement, params: &Value) -> Result<()> {
    let st = statement.st;
    let needed = if st.is_null() {
        0
    } else {
        // SAFETY: `st` is live.
        unsafe { ffi::sqlite3_bind_parameter_count(st) }
    };
    let st_state = state()?;
    let exact_seq: Option<Vec<Value>> = match params.kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        ValueKind::List(items) => Some(items.clone()),
        _ => None,
    };
    let dict = if exact_seq.is_some() {
        None
    } else {
        dict_kind(params)
    };
    if exact_seq.is_some() || (dict.is_none() && is_sequence(params)) {
        let count = match &exact_seq {
            Some(items) => items.len() as i64,
            None => interp.object_len(params)?,
        };
        if count != i64::from(needed) {
            return Err(sqlite_exc(
                Exc::ProgrammingError,
                format!(
                    "Incorrect number of bindings supplied. The current statement uses {needed}, \
                     and there are {count} supplied."
                ),
            ));
        }
        for i in 0..needed {
            // 3.12.3 warns for every named placeholder, `?NNN` included.
            if let Some(name) = param_name(st, i + 1) {
                warn_named_with_sequence(interp, (i + 1) as usize, &name)?;
            }
            let value = match &exact_seq {
                Some(items) => items[i as usize].clone(),
                None => interp.eval_index(params, Value::int(i64::from(i)))?,
            };
            bind_one(interp, st, i + 1, value, &st_state)?;
        }
        return Ok(());
    }
    let Some(exact_dict) = dict else {
        return Err(sqlite_exc(
            Exc::ProgrammingError,
            "parameters are of unsupported type",
        ));
    };
    for i in 1..=needed {
        let Some(name) = param_name(st, i) else {
            return Err(sqlite_exc(
                Exc::ProgrammingError,
                format!(
                    "Binding {i} has no name, but you supplied a dictionary (which has only names)."
                ),
            ));
        };
        let key_text: String = name.chars().skip(1).collect();
        let key = Value::string(&key_text);
        let missing = || {
            sqlite_exc(
                Exc::ProgrammingError,
                format!("You did not supply a value for binding parameter :{key_text}."),
            )
        };
        let value = if exact_dict {
            match interp.dict_lookup_value(params, &key)? {
                Some((_, value)) => value,
                None => return Err(missing()),
            }
        } else {
            match interp.eval_index(params, key) {
                Ok(value) => value,
                Err(err) if err.class_name_is("KeyError") || err.class_name_is("IndexError") => {
                    pyrust_core::reset_captured_error_frames();
                    return Err(missing());
                }
                Err(err) if err.class_name_is("LookupError") => {
                    pyrust_core::reset_captured_error_frames();
                    return Err(missing());
                }
                Err(err) => return Err(err),
            }
        };
        bind_one(interp, st, i, value, &st_state)?;
    }
    Ok(())
}

// ── Columns and rows ─────────────────────────────────────────────────────────

/// `_pysqlite_build_column_name`.
fn column_name(colname: &[u8], detect_types: c_int) -> Value {
    let mut len = colname.len();
    if detect_types & PARSE_COLNAMES != 0
        && let Some(pos) = colname.iter().position(|&b| b == b'[')
    {
        len = if pos > 0 && colname[pos - 1] == b' ' {
            pos - 1
        } else {
            pos
        };
    }
    Value::string(String::from_utf8_lossy(&colname[..len]))
}

fn raw_column_name<'a>(st: *mut ffi::sqlite3_stmt, i: c_int) -> &'a [u8] {
    // SAFETY: `st` is live; the name stays valid until the next prepare/step.
    let name = unsafe { ffi::sqlite3_column_name(st, i) };
    if name.is_null() {
        return &[];
    }
    // SAFETY: as above.
    unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes()
}

/// `_pysqlite_get_converter`: `converters[key.upper()]`.
fn get_converter(
    interp: &mut Interpreter,
    st_state: &ModState,
    key: &[u8],
) -> Result<Option<Value>> {
    let key = engine::decode_text(key)?;
    let upper = key.as_str().unwrap_or_default().to_uppercase();
    Ok(interp
        .dict_lookup_value(&st_state.converters, &Value::string(upper))?
        .map(|(_, value)| value))
}

/// `pysqlite_build_row_cast_map`.
fn build_row_cast_map(
    interp: &mut Interpreter,
    cur: &CursorInner,
    detect_types: c_int,
    st: *mut ffi::sqlite3_stmt,
) -> Result<()> {
    if detect_types == 0 {
        return Ok(());
    }
    let st_state = state()?;
    cur.row_cast_map.borrow_mut().clear();
    // SAFETY: `st` is live.
    let numcols = unsafe { ffi::sqlite3_column_count(st) };
    let mut map = Vec::with_capacity(numcols.max(0) as usize);
    for i in 0..numcols {
        let mut converter = None;
        if detect_types & PARSE_COLNAMES != 0 {
            let colname = raw_column_name(st, i);
            let mut type_start = None;
            for (pos, &byte) in colname.iter().enumerate() {
                if byte == b'[' {
                    type_start = Some(pos + 1);
                } else if byte == b']'
                    && let Some(start) = type_start
                {
                    converter = get_converter(interp, &st_state, &colname[start..pos])?;
                    break;
                }
            }
        }
        if converter.is_none() && detect_types & PARSE_DECLTYPES != 0 {
            // SAFETY: `st` is live.
            let decltype = unsafe { ffi::sqlite3_column_decltype(st, i) };
            if !decltype.is_null() {
                // SAFETY: as above.
                let decl = unsafe { std::ffi::CStr::from_ptr(decltype) }.to_bytes();
                let end = decl
                    .iter()
                    .position(|&b| b == b' ' || b == b'(')
                    .unwrap_or(decl.len());
                converter = get_converter(interp, &st_state, &decl[..end])?;
            }
        }
        map.push(converter.unwrap_or_else(Value::none));
    }
    *cur.row_cast_map.borrow_mut() = map;
    Ok(())
}

/// The `Could not decode to UTF-8 column ...` error (`buf[200]` in C).
fn decode_error(colname: &[u8], text: &[u8]) -> PyError {
    let text = text.split(|&b| b == 0).next().unwrap_or_default();
    let colname = colname.split(|&b| b == 0).next().unwrap_or_default();
    let mut msg = b"Could not decode to UTF-8 column '".to_vec();
    msg.extend_from_slice(colname);
    msg.extend_from_slice(b"' with text '");
    msg.extend_from_slice(text);
    msg.push(b'\'');
    msg.truncate(198);
    sqlite_exc(
        Exc::OperationalError,
        String::from_utf8_lossy(&msg).into_owned(),
    )
}

/// `_pysqlite_fetch_one_row`.
fn fetch_one_row(
    interp: &mut Interpreter,
    cur: &CursorInner,
    conn: &ConnInner,
    st: *mut ffi::sqlite3_stmt,
) -> Result<Value> {
    // SAFETY: `st` is live and positioned on a row.
    let numcols = unsafe { ffi::sqlite3_data_count(st) };
    let detect_types = conn.detect_types.get();
    let converters: Vec<Value> = if detect_types != 0 {
        cur.row_cast_map.borrow().clone()
    } else {
        Vec::new()
    };
    let text_factory = conn.text_factory.borrow().clone();
    let st_state = state()?;
    let text_kind = if text_factory.is_identical_to(&st_state.str_type) {
        0
    } else if text_factory.is_identical_to(&st_state.bytes_type) {
        1
    } else if text_factory.is_identical_to(&st_state.bytearray_type) {
        2
    } else {
        3
    };
    let mut row = Vec::with_capacity(numcols.max(0) as usize);
    for i in 0..numcols {
        let converter = converters.get(i as usize).filter(|c| !c.is_none());
        // SAFETY (whole block): `st` is live and positioned on a row; column
        // buffers stay valid until the next column access, and are copied.
        let item = if let Some(converter) = converter {
            let blob = unsafe { ffi::sqlite3_column_blob(st, i) };
            if blob.is_null() {
                Value::none()
            } else {
                let len = unsafe { ffi::sqlite3_column_bytes(st, i) };
                let bytes = unsafe { engine::raw_bytes(blob, len) }.to_vec();
                call(interp, converter.clone(), &[Value::bytes(bytes)])?
            }
        } else {
            match unsafe { ffi::sqlite3_column_type(st, i) } {
                ffi::SQLITE_NULL => Value::none(),
                ffi::SQLITE_INTEGER => Value::int(unsafe { ffi::sqlite3_column_int64(st, i) }),
                ffi::SQLITE_FLOAT => Value::float(unsafe { ffi::sqlite3_column_double(st, i) }),
                ffi::SQLITE_TEXT => {
                    let text = unsafe { ffi::sqlite3_column_text(st, i) };
                    let len = unsafe { ffi::sqlite3_column_bytes(st, i) };
                    let bytes = unsafe { engine::raw_bytes(text.cast(), len) };
                    match text_kind {
                        0 => match std::str::from_utf8(bytes) {
                            Ok(text) => Value::string(text),
                            Err(_) => return Err(decode_error(raw_column_name(st, i), bytes)),
                        },
                        1 => Value::bytes(bytes.to_vec()),
                        2 => call(
                            interp,
                            st_state.bytearray_type.clone(),
                            &[Value::bytes(bytes.to_vec())],
                        )?,
                        _ => call(
                            interp,
                            text_factory.clone(),
                            &[Value::bytes(bytes.to_vec())],
                        )?,
                    }
                }
                _ => {
                    let blob = unsafe { ffi::sqlite3_column_blob(st, i) };
                    let len = unsafe { ffi::sqlite3_column_bytes(st, i) };
                    Value::bytes(unsafe { engine::raw_bytes(blob, len) }.to_vec())
                }
            }
        };
        row.push(item);
    }
    Ok(Value::tuple(row))
}

fn step(interp: &mut Interpreter, st: *mut ffi::sqlite3_stmt) -> c_int {
    // SAFETY: `st` is a live statement (callers check NULL).
    with_callbacks(interp, || unsafe { ffi::sqlite3_step(st) })
}

// ── Execution ────────────────────────────────────────────────────────────────

/// Where the parameter sets of one execution come from.
enum ParamSets {
    One(Option<Value>),
    Iter(Value),
}

impl ParamSets {
    fn next(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self {
            ParamSets::One(params) => Ok(params.take()),
            ParamSets::Iter(iter) => match interp.call_next(iter, None) {
                Ok(value) => Ok(Some(value)),
                Err(err) if crate::interpreter::is_stop_iteration_error(&err) => {
                    pyrust_core::reset_captured_error_frames();
                    Ok(None)
                }
                Err(err) => Err(err),
            },
        }
    }
}

/// `PyIter_Check`.
fn is_iterator(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::Generator(_))
        || crate::interpreter::lookup_value_special_method(value, "__next__").is_some()
}

/// The body of `_pysqlite_query_execute`; `Ok(true)` when `lastrowid`
/// must be updated.
fn execute_body(
    interp: &mut Interpreter,
    cur: &CursorInner,
    conn: &ConnInner,
    db: *mut ffi::sqlite3,
    multiple: bool,
    sql: &str,
    mut sets: ParamSets,
) -> Result<bool> {
    let previous = cur.statement.borrow().clone();
    if let Some(statement) = previous {
        statement.reset();
    }
    *cur.description.borrow_mut() = Value::none();

    *cur.statement.borrow_mut() = None;
    let mut statement = conn.cached_statement(interp, sql)?;
    *cur.statement.borrow_mut() = Some(Rc::clone(&statement));

    let st0 = statement.st;
    // SAFETY: `sqlite3_stmt_readonly(NULL)` is defined (returns 1).
    if multiple && unsafe { ffi::sqlite3_stmt_readonly(st0) } != 0 {
        return Err(sqlite_exc(
            Exc::ProgrammingError,
            "executemany() can only execute DML statements.",
        ));
    }
    if statement.busy() {
        *cur.statement.borrow_mut() = None;
        statement = connection::statement_create(interp, conn, sql)?;
        *cur.statement.borrow_mut() = Some(Rc::clone(&statement));
    }
    statement.reset();
    cur.rowcount.set(if statement.is_dml { 0 } else { -1 });

    // An implicit transaction starts before a DML statement (#9924).
    if conn.autocommit.get() == Autocommit::Legacy
        && conn.isolation_level.get().is_some()
        && statement.is_dml
        && !conn.in_transaction()
    {
        conn.begin(interp)?;
    }

    let st = statement.st;
    while let Some(params) = sets.next(interp)? {
        bind_parameters(interp, &statement, &params)?;
        if st.is_null() {
            // `sqlite3_step(NULL)` fails without an error on the handle:
            // CPython returns the cursor untouched (no `lastrowid` update).
            return Ok(false);
        }
        let rc = step(interp, st);
        if rc != ffi::SQLITE_DONE && rc != ffi::SQLITE_ROW {
            engine::print_or_clear_pending(interp);
            return match db_error(interp, db) {
                Some(err) => Err(err),
                None => Ok(false),
            };
        }
        if let Some(err) = engine::take_pending_error() {
            return Err(err);
        }
        if let Err(err) = build_row_cast_map(interp, cur, conn.detect_types.get(), st) {
            let exc = sqlite_exc(Exc::OperationalError, "Error while building row_cast_map");
            return Err(super::chain_cause(interp, exc, err));
        }
        // SAFETY: `st` is live.
        let numcols = unsafe { ffi::sqlite3_column_count(st) };
        if cur.description.borrow().is_none() && numcols > 0 {
            let detect_types = conn.detect_types.get();
            let mut description = Vec::with_capacity(numcols as usize);
            for i in 0..numcols {
                let name = column_name(raw_column_name(st, i), detect_types);
                description.push(Value::tuple(vec![
                    name,
                    Value::none(),
                    Value::none(),
                    Value::none(),
                    Value::none(),
                    Value::none(),
                    Value::none(),
                ]));
            }
            *cur.description.borrow_mut() = Value::tuple(description);
        }
        if rc == ffi::SQLITE_DONE {
            if statement.is_dml {
                // SAFETY: `db` is live.
                let changes = unsafe { ffi::sqlite3_changes(db) };
                cur.rowcount.set(cur.rowcount.get() + i64::from(changes));
            }
            statement.reset();
        }
    }
    Ok(!multiple)
}

/// `_pysqlite_query_execute`.
fn query_execute(
    interp: &mut Interpreter,
    this: &Value,
    multiple: bool,
    sql: &str,
    params: Option<Value>,
) -> Result<Value> {
    let (cur, conn, db) = check_cursor(this)?;
    let _ = engine::take_pending_error();
    let outcome = {
        let _lock = Lock::new(&cur);
        let sets = if multiple {
            let params = params.unwrap_or_else(Value::none);
            if is_iterator(&params) {
                Ok(ParamSets::Iter(params))
            } else {
                crate::interpreter::make_iterator(interp, &params).map(ParamSets::Iter)
            }
        } else {
            Ok(ParamSets::One(Some(
                params.unwrap_or_else(|| Value::tuple(Vec::new())),
            )))
        };
        sets.and_then(|sets| execute_body(interp, &cur, &conn, db, multiple, sql, sets))
    };
    match outcome {
        Ok(update_lastrowid) => {
            if update_lastrowid {
                // SAFETY: `db` is live.
                let rowid = unsafe { ffi::sqlite3_last_insert_rowid(db) };
                *cur.lastrowid.borrow_mut() = Value::int(rowid);
            }
            let done = cur
                .statement
                .borrow()
                .as_ref()
                .is_some_and(|statement| !statement.busy());
            if done {
                *cur.statement.borrow_mut() = None;
            }
            Ok(this.clone())
        }
        Err(err) => {
            let _ = engine::take_pending_error();
            let statement = cur.statement.borrow_mut().take();
            if let Some(statement) = statement {
                statement.reset();
            }
            cur.rowcount.set(-1);
            Err(err)
        }
    }
}

/// `Cursor.execute(sql, parameters=(), /)`.
pub(super) fn execute(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "execute",
        params: &["sql", "parameters"],
        posonly: 2,
        required: 1,
        maxpos: 2,
    };
    let mut b = SIG.bind(args)?;
    let sql = b.req(0);
    let Some(sql) = str_text(&sql) else {
        return Err(args::arg_type_error("execute", "1", "str", &sql));
    };
    let params = b.opt(1);
    query_execute(interp, this, false, &sql, params)
}

/// `Cursor.executemany(sql, seq_of_parameters, /)`.
pub(super) fn executemany(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "executemany",
        params: &["sql", "seq_of_parameters"],
        posonly: 2,
        required: 2,
        maxpos: 2,
    };
    let mut b = SIG.bind(args)?;
    let sql = b.req(0);
    let Some(sql) = str_text(&sql) else {
        return Err(args::arg_type_error("executemany", "1", "str", &sql));
    };
    let params = b.req(1);
    query_execute(interp, this, true, &sql, Some(params))
}

/// Run `sql` as the connection's default cursor would (`Connection.execute`
/// and `Connection.executemany`).
pub(super) fn execute_on(
    interp: &mut Interpreter,
    cursor: &Value,
    multiple: bool,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    if multiple {
        executemany(interp, cursor, args)
    } else {
        execute(interp, cursor, args)
    }
}

/// `Cursor.executescript(sql_script, /)`.
pub(super) fn executescript(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "executescript",
        params: &["sql_script"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let script = b.req(0);
    if str_text(&script).is_none() {
        return Err(type_error(format!(
            "executescript() argument must be str, not {}",
            value_type_name_str(&script)
        )));
    }
    let script = c_str("executescript", "", &script)?;
    let (_cur, conn, db) = check_cursor(this)?;
    engine::check_encodable(&script)?;
    // SAFETY: `db` is live.
    let max_length = unsafe { ffi::sqlite3_limit(db, ffi::SQLITE_LIMIT_SQL_LENGTH, -1) };
    if script.len() > max_length.max(0) as usize {
        return Err(sqlite_exc(Exc::DataError, "query string is too large"));
    }
    if conn.autocommit.get() == Autocommit::Legacy && conn.in_transaction() {
        let rc = with_callbacks(interp, || {
            // SAFETY: `db` is live.
            unsafe {
                ffi::sqlite3_exec(
                    db,
                    c"COMMIT".as_ptr(),
                    None,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            }
        });
        if rc != ffi::SQLITE_OK {
            engine::print_or_clear_pending(interp);
            return Err(db_error_or(interp, db, rc));
        }
    }
    let c_script =
        CString::new(script.as_str()).map_err(|_| args::value_error("embedded null character"))?;
    let base = c_script.as_ptr();
    let total = script.len();
    let mut offset = 0usize;
    loop {
        let mut tail: *const c_char = ptr::null();
        let rc = with_callbacks(interp, || {
            let mut stmt: *mut ffi::sqlite3_stmt = ptr::null_mut();
            // SAFETY: `base + offset` points into the NUL-terminated script.
            let mut rc = unsafe {
                ffi::sqlite3_prepare_v2(
                    db,
                    base.add(offset),
                    (total - offset + 1) as c_int,
                    &mut stmt,
                    &mut tail,
                )
            };
            if rc == ffi::SQLITE_OK {
                // SAFETY: `stmt` is the statement just prepared (or NULL).
                unsafe {
                    loop {
                        rc = ffi::sqlite3_step(stmt);
                        if rc != ffi::SQLITE_ROW {
                            break;
                        }
                    }
                    rc = ffi::sqlite3_finalize(stmt);
                }
            }
            rc
        });
        if rc != ffi::SQLITE_OK {
            engine::print_or_clear_pending(interp);
            return Err(db_error_or(interp, db, rc));
        }
        if let Some(err) = engine::take_pending_error() {
            return Err(err);
        }
        if tail.is_null() {
            break;
        }
        // SAFETY: `tail` points into `c_script`.
        let next = unsafe { tail.offset_from(base) }.max(0) as usize;
        if next >= total || next <= offset {
            break;
        }
        offset = next;
    }
    Ok(this.clone())
}

/// `pysqlite_cursor_iternext`: the next row, or `None` when exhausted.
pub(super) fn iternext(interp: &mut Interpreter, this: &Value) -> Result<Option<Value>> {
    let (cur, conn, db) = check_cursor(this)?;
    let Some(statement) = cur.statement.borrow().clone() else {
        return Ok(None);
    };
    let st = statement.st;
    if st.is_null() {
        return Ok(None);
    }
    let row = {
        let _lock = Lock::new(&cur);
        fetch_one_row(interp, &cur, &conn, st)?
    };
    let rc = step(interp, st);
    if rc == ffi::SQLITE_DONE {
        if statement.is_dml {
            // SAFETY: `db` is live.
            cur.rowcount
                .set(i64::from(unsafe { ffi::sqlite3_changes(db) }));
        }
        statement.reset();
        *cur.statement.borrow_mut() = None;
    } else if rc != ffi::SQLITE_ROW {
        engine::print_or_clear_pending(interp);
        let err = db_error_or(interp, db, rc);
        statement.reset();
        *cur.statement.borrow_mut() = None;
        return Err(err);
    }
    if let Some(err) = engine::take_pending_error() {
        return Err(err);
    }
    let factory = cur.row_factory.borrow().clone();
    if factory.is_none() {
        return Ok(Some(row));
    }
    if let ValueKind::PyClass(class) = factory.kind() {
        let st_state = state()?;
        if Rc::ptr_eq(class, &st_state.row_type) {
            let description = cur.description.borrow().clone();
            return super::row::make(&st_state.row_type, description, row).map(Some);
        }
    }
    call(interp, factory, &[this.clone(), row]).map(Some)
}

/// `Cursor.fetchone()`.
pub(super) fn fetchone(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    Ok(iternext(interp, this)?.unwrap_or_else(Value::none))
}

/// `Cursor.fetchmany(size=cursor.arraysize)`.
pub(super) fn fetchmany(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "fetchmany",
        params: &["size"],
        posonly: 0,
        required: 0,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let maxrows = match b.opt(0) {
        Some(v) => c_int(interp, &v)?,
        None => initialized(this)?.arraysize.get(),
    };
    let mut rows = Vec::new();
    let mut counter: c_int = 0;
    while let Some(row) = iternext(interp, this)? {
        rows.push(row);
        counter = counter.wrapping_add(1);
        if counter == maxrows {
            break;
        }
    }
    Ok(Value::list(rows))
}

/// `Cursor.fetchall()`.
pub(super) fn fetchall(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let mut rows = Vec::new();
    while let Some(row) = iternext(interp, this)? {
        rows.push(row);
    }
    Ok(Value::list(rows))
}

/// `Cursor.close()`.
pub(super) fn close(this: &Value) -> Result<()> {
    let cur = initialized(this)?;
    if cur.locked.get() {
        return Err(recursive_use());
    }
    let conn = cur.conn()?;
    conn.check_thread()?;
    conn.check_open()?;
    let statement = cur.statement.borrow_mut().take();
    if let Some(statement) = statement {
        statement.reset();
    }
    cur.closed.set(true);
    Ok(())
}

/// `Cursor.__next__`.
pub(super) fn next(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    match iternext(interp, this)? {
        Some(row) => Ok(row),
        None => Err(PyError::named("StopIteration", String::new())),
    }
}
