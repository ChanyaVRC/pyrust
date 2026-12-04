//! `sqlite3.Connection` (`Modules/_sqlite/connection.c`) and the prepared
//! statement objects it caches (`statement.c`).

use std::cell::{Cell, RefCell};
use std::ffi::{CString, c_char, c_int, c_void};
use std::ptr;
use std::rc::{Rc, Weak};

use indexmap::IndexMap;
use rusqlite::ffi;

use super::args::{self, Clinic, c_bool, c_double, c_int, c_str, str_text, type_error};
use super::blob::BlobInner;
use super::callbacks::{self, CallbackCtx};
use super::engine::{self, Exc, call, db_error_or, pos, sqlite_exc, state, with_callbacks};
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, current_os_thread_ident};
use crate::value::{Value, ValueKind};

unsafe extern "C" {
    // Blocklisted from `libsqlite3-sys`'s bindings but compiled into the
    // bundled library.
    fn sqlite3_close_v2(db: *mut ffi::sqlite3) -> c_int;
}

pub(super) const LEGACY_TRANSACTION_CONTROL: i64 = -1;

/// `enum autocommit_mode`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Autocommit {
    Legacy,
    Enabled,
    Disabled,
}

// ── Statements ───────────────────────────────────────────────────────────────

/// `pysqlite_Statement`: a prepared statement (NULL for empty SQL).
pub(super) struct Statement {
    pub(super) st: *mut ffi::sqlite3_stmt,
    pub(super) is_dml: bool,
}

impl Statement {
    pub(super) fn busy(&self) -> bool {
        // SAFETY: `st` is NULL or a live statement owned by `self`.
        !self.st.is_null() && unsafe { ffi::sqlite3_stmt_busy(self.st) } != 0
    }

    /// `stmt_reset`.
    pub(super) fn reset(&self) {
        if !self.st.is_null() {
            // SAFETY: `st` is a live statement owned by `self`.
            unsafe { ffi::sqlite3_reset(self.st) };
        }
    }
}

impl Drop for Statement {
    fn drop(&mut self) {
        if !self.st.is_null() {
            // SAFETY: `st` is owned by `self`; the connection may already be
            // a zombie (`sqlite3_close_v2`), which still accepts finalize.
            unsafe { ffi::sqlite3_finalize(self.st) };
        }
    }
}

/// `lstrip_sql`: skip whitespace and comments; `None` when nothing is left.
fn lstrip_sql(sql: &[u8]) -> Option<usize> {
    let mut pos = 0;
    while pos < sql.len() {
        match sql[pos] {
            b' ' | b'\t' | b'\x0c' | b'\n' | b'\r' => pos += 1,
            b'-' if sql.get(pos + 1) == Some(&b'-') => {
                pos += 2;
                while pos < sql.len() && sql[pos] != b'\n' {
                    pos += 1;
                }
                if pos >= sql.len() {
                    return None;
                }
            }
            b'/' if sql.get(pos + 1) == Some(&b'*') => {
                pos += 2;
                while pos < sql.len() && !(sql[pos] == b'*' && sql.get(pos + 1) == Some(&b'/')) {
                    pos += 1;
                }
                if pos >= sql.len() {
                    return None;
                }
                pos += 2;
            }
            0 => return None,
            _ => return Some(pos),
        }
    }
    None
}

fn starts_with_ci(text: &[u8], prefix: &str) -> bool {
    text.len() >= prefix.len() && text[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// `pysqlite_statement_create`.
pub(super) fn statement_create(
    interp: &mut Interpreter,
    conn: &ConnInner,
    sql: &str,
) -> Result<Rc<Statement>> {
    let db = conn.db.get();
    engine::check_encodable(sql)?;
    // SAFETY: `db` is a live connection (checked by the caller).
    let max_length = unsafe { ffi::sqlite3_limit(db, ffi::SQLITE_LIMIT_SQL_LENGTH, -1) };
    if sql.len() > max_length.max(0) as usize {
        return Err(sqlite_exc(Exc::DataError, "query string is too large"));
    }
    if sql.contains('\0') {
        return Err(sqlite_exc(
            Exc::ProgrammingError,
            "the query contains a null character",
        ));
    }
    let c_sql = CString::new(sql)
        .map_err(|_| sqlite_exc(Exc::ProgrammingError, "the query contains a null character"))?;
    let mut stmt: *mut ffi::sqlite3_stmt = ptr::null_mut();
    let mut tail: *const c_char = ptr::null();
    let rc = with_callbacks(interp, || {
        // SAFETY: `db` is live; `c_sql` is NUL-terminated and outlives the call.
        unsafe {
            ffi::sqlite3_prepare_v2(
                db,
                c_sql.as_ptr(),
                (sql.len() + 1) as c_int,
                &mut stmt,
                &mut tail,
            )
        }
    });
    if rc != ffi::SQLITE_OK {
        engine::print_or_clear_pending(interp);
        return Err(db_error_or(interp, db, rc));
    }
    // Owning the handle first finalizes it on the error path below.
    let mut statement = Statement {
        st: stmt,
        is_dml: false,
    };
    let consumed = if tail.is_null() {
        sql.len()
    } else {
        // SAFETY: `tail` points into `c_sql`.
        (unsafe { tail.offset_from(c_sql.as_ptr()) }).max(0) as usize
    };
    if lstrip_sql(&sql.as_bytes()[consumed.min(sql.len())..]).is_some() {
        return Err(sqlite_exc(
            Exc::ProgrammingError,
            "You can only execute one statement at a time.",
        ));
    }
    let bytes = sql.as_bytes();
    statement.is_dml = lstrip_sql(bytes).is_some_and(|start| {
        let p = &bytes[start..];
        starts_with_ci(p, "insert")
            || starts_with_ci(p, "update")
            || starts_with_ci(p, "delete")
            || starts_with_ci(p, "replace")
    });
    Ok(Rc::new(statement))
}

/// The LRU statement cache (`functools.lru_cache(maxsize)` in CPython).
pub(super) struct StmtCache {
    capacity: usize,
    entries: IndexMap<String, Rc<Statement>>,
}

impl StmtCache {
    fn new(capacity: usize) -> Self {
        StmtCache {
            capacity,
            entries: IndexMap::new(),
        }
    }
}

// ── Connection state ─────────────────────────────────────────────────────────

/// The native part of a `sqlite3.Connection`.
pub(super) struct ConnInner {
    pub(super) db: Cell<*mut ffi::sqlite3>,
    pub(super) detect_types: Cell<c_int>,
    pub(super) isolation_level: Cell<Option<&'static str>>,
    pub(super) autocommit: Cell<Autocommit>,
    check_same_thread: Cell<bool>,
    thread_ident: Cell<i64>,
    pub(super) row_factory: RefCell<Value>,
    pub(super) text_factory: RefCell<Value>,
    cache: RefCell<StmtCache>,
    pub(super) blobs: RefCell<Vec<Weak<BlobInner>>>,
    authorizer_ctx: RefCell<Option<Box<CallbackCtx>>>,
    progress_ctx: RefCell<Option<Box<CallbackCtx>>>,
    trace_ctx: RefCell<Option<Box<CallbackCtx>>>,
}

impl ConnInner {
    /// `connection_close` (without the `ROLLBACK` of `autocommit=False`).
    fn close_db(&self) {
        self.cache.borrow_mut().entries.clear();
        let db = self.db.replace(ptr::null_mut());
        if db.is_null() {
            return;
        }
        // SAFETY: `db` was a live handle; `close_v2` defers the real close
        // until outstanding statements and blobs are finalized.
        unsafe { sqlite3_close_v2(db) };
        // `free_callback_contexts`: SQLite no longer calls the hooks.
        self.authorizer_ctx.borrow_mut().take();
        self.progress_ctx.borrow_mut().take();
        self.trace_ctx.borrow_mut().take();
    }

    /// `pysqlite_check_thread`.
    pub(super) fn check_thread(&self) -> Result<()> {
        if self.check_same_thread.get() {
            let current = current_os_thread_ident();
            if current != self.thread_ident.get() {
                return Err(sqlite_exc(
                    Exc::ProgrammingError,
                    format!(
                        "SQLite objects created in a thread can only be used in that same thread. \
                         The object was created in thread id {} and this is thread id {}.",
                        self.thread_ident.get(),
                        current
                    ),
                ));
            }
        }
        Ok(())
    }

    /// `pysqlite_check_connection` (initialized is implied by existence).
    pub(super) fn check_open(&self) -> Result<*mut ffi::sqlite3> {
        let db = self.db.get();
        if db.is_null() {
            return Err(sqlite_exc(
                Exc::ProgrammingError,
                "Cannot operate on a closed database.",
            ));
        }
        Ok(db)
    }

    /// `get_statement_from_cache`.
    pub(super) fn cached_statement(
        &self,
        interp: &mut Interpreter,
        sql: &str,
    ) -> Result<Rc<Statement>> {
        {
            let mut cache = self.cache.borrow_mut();
            if let Some(index) = cache.entries.get_index_of(sql) {
                let last = cache.entries.len() - 1;
                cache.entries.move_index(index, last);
                return Ok(Rc::clone(&cache.entries[last]));
            }
        }
        let statement = statement_create(interp, self, sql)?;
        let mut cache = self.cache.borrow_mut();
        if cache.capacity > 0 {
            if cache.entries.len() >= cache.capacity {
                cache.entries.shift_remove_index(0);
            }
            cache.entries.insert(sql.to_owned(), Rc::clone(&statement));
        }
        Ok(statement)
    }

    /// `connection_exec_stmt`.
    pub(super) fn exec_stmt(&self, interp: &mut Interpreter, sql: &str) -> Result<()> {
        let db = self.check_open()?;
        let c_sql = CString::new(sql).map_err(|_| type_error("embedded null character"))?;
        let rc = with_callbacks(interp, || {
            let mut stmt: *mut ffi::sqlite3_stmt = ptr::null_mut();
            // SAFETY: `db` is live; `c_sql` is NUL-terminated.
            let mut rc = unsafe {
                ffi::sqlite3_prepare_v2(db, c_sql.as_ptr(), -1, &mut stmt, ptr::null_mut())
            };
            if rc == ffi::SQLITE_OK {
                // SAFETY: `stmt` is the statement just prepared.
                unsafe {
                    ffi::sqlite3_step(stmt);
                    rc = ffi::sqlite3_finalize(stmt);
                }
            }
            rc
        });
        engine::print_or_clear_pending(interp);
        if rc != ffi::SQLITE_OK {
            return Err(db_error_or(interp, db, rc));
        }
        Ok(())
    }

    /// `begin_transaction`: `BEGIN <isolation_level>`.
    pub(super) fn begin(&self, interp: &mut Interpreter) -> Result<()> {
        let level = self.isolation_level.get().unwrap_or("");
        self.exec_stmt(interp, &format!("BEGIN {level}"))
    }

    /// `sqlite3_get_autocommit(db) == 0`.
    pub(super) fn in_transaction(&self) -> bool {
        let db = self.db.get();
        // SAFETY: `db` is checked non-NULL.
        !db.is_null() && unsafe { ffi::sqlite3_get_autocommit(db) } == 0
    }

    fn close_all_blobs(&self) {
        let blobs: Vec<Weak<BlobInner>> = self.blobs.borrow_mut().drain(..).collect();
        for blob in blobs {
            if let Some(blob) = blob.upgrade() {
                blob.close();
            }
        }
    }

    pub(super) fn register_blob(&self, blob: &Rc<BlobInner>) {
        let mut blobs = self.blobs.borrow_mut();
        if blobs.len() >= 32 {
            blobs.retain(|weak| weak.strong_count() > 0);
        }
        blobs.push(Rc::downgrade(blob));
    }
}

impl Drop for ConnInner {
    fn drop(&mut self) {
        // `connection_dealloc` → `connection_close`: an open `autocommit=False`
        // transaction is rolled back before closing.
        let db = self.db.get();
        if !db.is_null()
            && self.autocommit.get() == Autocommit::Disabled
            // SAFETY: `db` is live.
            && unsafe { ffi::sqlite3_get_autocommit(db) } == 0
        {
            // SAFETY: `db` is live; no Python callback can run without an
            // interpreter scope, so hooks see no interpreter and do nothing.
            unsafe {
                ffi::sqlite3_exec(
                    db,
                    c"ROLLBACK".as_ptr(),
                    None,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
        }
        self.close_all_blobs();
        self.close_db();
    }
}

/// Native state of a `sqlite3.Connection` instance.
pub(super) struct ConnState(pub(super) Rc<ConnInner>);

/// The connection behind `value`, without any check.
pub(super) fn conn_inner(value: &Value) -> Option<Rc<ConnInner>> {
    try_with_native_state::<ConnState, _>(value, |st| Rc::clone(&st.0))
}

fn not_initialized() -> PyError {
    sqlite_exc(
        Exc::ProgrammingError,
        "Base Connection.__init__ not called.",
    )
}

/// The connection behind `value`; `Base Connection.__init__ not called.`
/// when it was never initialized.
pub(super) fn initialized(value: &Value) -> Result<Rc<ConnInner>> {
    conn_inner(value).ok_or_else(not_initialized)
}

/// `pysqlite_check_connection` only.
pub(super) fn checked_open(value: &Value) -> Result<(Rc<ConnInner>, *mut ffi::sqlite3)> {
    let conn = initialized(value)?;
    let db = conn.check_open()?;
    Ok((conn, db))
}

/// `pysqlite_check_thread(self) && pysqlite_check_connection(self)`.
pub(super) fn checked(value: &Value) -> Result<(Rc<ConnInner>, *mut ffi::sqlite3)> {
    let conn = initialized(value)?;
    conn.check_thread()?;
    let db = conn.check_open()?;
    Ok((conn, db))
}

/// Whether `value` is a `sqlite3.Connection` (or subclass) instance.
pub(super) fn is_connection(value: &Value) -> Result<bool> {
    let ValueKind::PyInstance(inst) = value.kind() else {
        return Ok(false);
    };
    let class = Rc::clone(&inst.borrow().class);
    let base = state()?.connection_type;
    Ok(crate::interpreter::class_is_subclass_of(&class, &base))
}

// ── Argument converters ──────────────────────────────────────────────────────

/// `isolation_level_converter`.
pub(super) fn isolation_level(value: &Value) -> Result<Option<&'static str>> {
    if value.is_none() {
        return Ok(None);
    }
    let Some(text) = str_text(value) else {
        return Err(type_error("isolation_level must be str or None"));
    };
    if text.contains('\0') {
        return Err(args::value_error("embedded null character"));
    }
    for level in ["", "DEFERRED", "IMMEDIATE", "EXCLUSIVE"] {
        if text.eq_ignore_ascii_case(level) {
            return Ok(Some(level));
        }
    }
    Err(args::value_error(
        "isolation_level string must be '', 'DEFERRED', 'IMMEDIATE', or 'EXCLUSIVE'",
    ))
}

/// `autocommit_converter`.
pub(super) fn autocommit_mode(value: &Value) -> Result<Autocommit> {
    match value.kind() {
        ValueKind::Bool(true) => return Ok(Autocommit::Enabled),
        ValueKind::Bool(false) => return Ok(Autocommit::Disabled),
        ValueKind::Int(LEGACY_TRANSACTION_CONTROL) => return Ok(Autocommit::Legacy),
        _ => {}
    }
    if let Some(backing) = crate::interpreter::builtin_data_backing(value)
        && backing.as_int() == Some(LEGACY_TRANSACTION_CONTROL)
        && !matches!(backing.kind(), ValueKind::Bool(_))
    {
        return Ok(Autocommit::Legacy);
    }
    Err(args::value_error(
        "autocommit must be True, False, or sqlite3.LEGACY_TRANSACTION_CONTROL",
    ))
}

/// `PyUnicode_FSConverter`: the database path as bytes.
fn fs_path(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    let path = match value.kind() {
        ValueKind::Str(_) | ValueKind::Bytes(_) => value.clone(),
        _ => {
            // `os.fspath()`: str / bytes subclasses and `os.PathLike`.
            let os = interp.load_module("os")?;
            let fspath = interp.get_attr(&os, "fspath")?;
            call(interp, fspath, std::slice::from_ref(value))?
        }
    };
    let bytes = if let Some(text) = str_text(&path) {
        engine::check_encodable(&text)?;
        text.into_bytes()
    } else {
        match crate::interpreter::builtin_data_backing(&path)
            .unwrap_or(path)
            .kind()
        {
            ValueKind::Bytes(bytes) => bytes.as_ref().clone(),
            _ => Vec::new(),
        }
    };
    if bytes.contains(&0) {
        return Err(args::value_error("embedded null byte"));
    }
    Ok(bytes)
}

// ── Connection methods ───────────────────────────────────────────────────────

const INIT: Clinic = Clinic {
    fname: "Connection",
    params: &[
        "database",
        "timeout",
        "detect_types",
        "isolation_level",
        "check_same_thread",
        "factory",
        "cached_statements",
        "uri",
        "autocommit",
    ],
    posonly: 0,
    required: 1,
    maxpos: 8,
};

/// `pysqlite_connection_init`.
pub(super) fn init(interp: &mut Interpreter, this: &Value, args: &[ExpandedCallArg]) -> Result<()> {
    let mut b = INIT.bind(args)?;
    let database = b.req(0);
    let timeout = match b.opt(1) {
        Some(v) => c_double(interp, &v)?,
        None => 5.0,
    };
    let detect_types = match b.opt(2) {
        Some(v) => c_int(interp, &v)?,
        None => 0,
    };
    let isolation = match b.opt(3) {
        Some(v) => isolation_level(&v)?,
        None => Some(""),
    };
    let check_same_thread = match b.opt(4) {
        Some(v) => c_bool(interp, &v)?,
        None => true,
    };
    let _factory = b.opt(5);
    let cache_size = match b.opt(6) {
        Some(v) => c_int(interp, &v)?,
        None => 128,
    };
    let uri = match b.opt(7) {
        Some(v) => c_bool(interp, &v)?,
        None => false,
    };
    let autocommit = match b.opt(8) {
        Some(v) => autocommit_mode(&v)?,
        None => Autocommit::Legacy,
    };

    interp.emit_audit_event("sqlite3.connect", std::slice::from_ref(&database))?;
    let path = fs_path(interp, &database)?;

    if let Some(old) = conn_inner(this) {
        old.close_all_blobs();
        old.close_db();
    }

    let c_path = CString::new(path).map_err(|_| args::value_error("embedded null byte"))?;
    let mut db: *mut ffi::sqlite3 = ptr::null_mut();
    let mut flags = ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE;
    if uri {
        flags |= ffi::SQLITE_OPEN_URI;
    }
    // SAFETY: `c_path` is NUL-terminated; `db` receives the new handle.
    let rc = unsafe { ffi::sqlite3_open_v2(c_path.as_ptr(), &mut db, flags, ptr::null()) };
    if rc == ffi::SQLITE_OK {
        // SAFETY: `db` is the handle just opened.
        unsafe { ffi::sqlite3_busy_timeout(db, (timeout * 1000.0) as c_int) };
    }
    if db.is_null() && rc == ffi::SQLITE_NOMEM {
        return Err(PyError::named("MemoryError", String::new()));
    }
    if rc != ffi::SQLITE_OK {
        let err = db_error_or(interp, db, rc);
        // SAFETY: `db` is NULL or a handle with nothing attached.
        unsafe { ffi::sqlite3_close(db) };
        return Err(err);
    }
    // The bundled SQLite is built with `SQLITE_DEFAULT_FOREIGN_KEYS=1`;
    // CPython's system SQLite leaves foreign key enforcement off.
    // SAFETY: `db` is live; the variadic call takes (int, int*).
    unsafe {
        ffi::sqlite3_db_config(
            db,
            ffi::SQLITE_DBCONFIG_ENABLE_FKEY,
            0 as c_int,
            ptr::null_mut::<c_int>(),
        )
    };

    let str_type = text_type(interp, "str")?;
    let inner = Rc::new(ConnInner {
        db: Cell::new(db),
        detect_types: Cell::new(detect_types),
        isolation_level: Cell::new(isolation),
        autocommit: Cell::new(autocommit),
        check_same_thread: Cell::new(check_same_thread),
        thread_ident: Cell::new(current_os_thread_ident()),
        row_factory: RefCell::new(Value::none()),
        text_factory: RefCell::new(str_type),
        cache: RefCell::new(StmtCache::new(cache_size.max(0) as usize)),
        blobs: RefCell::new(Vec::new()),
        authorizer_ctx: RefCell::new(None),
        progress_ctx: RefCell::new(None),
        trace_ctx: RefCell::new(None),
    });
    set_native_state(this, ConnState(Rc::clone(&inner)))?;
    interp.emit_audit_event("sqlite3.connect/handle", std::slice::from_ref(this))?;
    if autocommit == Autocommit::Disabled {
        inner.exec_stmt(interp, "BEGIN")?;
    }
    Ok(())
}

/// The builtin type `name` (`str`, `bytes`, `bytearray`).
pub(super) fn text_type(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `Connection.cursor(factory=Cursor)`.
pub(super) fn cursor(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "cursor",
        params: &["factory"],
        posonly: 0,
        required: 0,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let factory = b.opt(0);
    new_cursor(interp, this, factory)
}

/// `pysqlite_connection_cursor_impl`.
pub(super) fn new_cursor(
    interp: &mut Interpreter,
    this: &Value,
    factory: Option<Value>,
) -> Result<Value> {
    let (conn, _) = checked(this)?;
    let st = state()?;
    let cursor = match factory {
        None => super::cursor::create(interp, &st.cursor_type, this)?,
        Some(factory) => call(interp, factory, std::slice::from_ref(this))?,
    };
    let is_cursor = match cursor.kind() {
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            crate::interpreter::class_is_subclass_of(&class, &st.cursor_type)
        }
        _ => false,
    };
    if !is_cursor {
        return Err(type_error(format!(
            "factory must return a cursor, not {}",
            crate::interpreter::value_type_name_str(&cursor)
        )));
    }
    let row_factory = conn.row_factory.borrow().clone();
    if !row_factory.is_none() {
        super::cursor::set_row_factory(&cursor, row_factory)?;
    }
    Ok(cursor)
}

/// `Connection.close()`.
pub(super) fn close(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let conn = initialized(this)?;
    conn.check_thread()?;
    conn.close_all_blobs();
    if conn.db.get().is_null() {
        return Ok(());
    }
    let mut result = Ok(());
    if conn.autocommit.get() == Autocommit::Disabled && conn.in_transaction() {
        result = conn.exec_stmt(interp, "ROLLBACK");
    }
    conn.close_db();
    result
}

/// `Connection.commit()`.
pub(super) fn commit(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let (conn, _) = checked(this)?;
    match conn.autocommit.get() {
        Autocommit::Legacy => {
            if conn.in_transaction() {
                conn.exec_stmt(interp, "COMMIT")?;
            }
        }
        Autocommit::Disabled => {
            conn.exec_stmt(interp, "COMMIT")?;
            conn.exec_stmt(interp, "BEGIN")?;
        }
        Autocommit::Enabled => {}
    }
    Ok(())
}

/// `Connection.rollback()`.
pub(super) fn rollback(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let (conn, _) = checked(this)?;
    match conn.autocommit.get() {
        Autocommit::Legacy => {
            if conn.in_transaction() {
                conn.exec_stmt(interp, "ROLLBACK")?;
            }
        }
        Autocommit::Disabled => {
            conn.exec_stmt(interp, "ROLLBACK")?;
            conn.exec_stmt(interp, "BEGIN")?;
        }
        Autocommit::Enabled => {}
    }
    Ok(())
}

/// `Connection.__exit__(type, value, traceback, /)`.
pub(super) fn exit(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "__exit__",
        params: &["type", "value", "traceback"],
        posonly: 3,
        required: 3,
        maxpos: 3,
    };
    let mut b = SIG.bind(args)?;
    let (t, v, tb) = (b.req(0), b.req(1), b.req(2));
    if t.is_none() && v.is_none() && tb.is_none() {
        if let Err(err) = commit(interp, this) {
            // Commit failed; try to roll back to unlock the database.
            let _ = rollback(interp, this);
            return Err(err);
        }
    } else {
        rollback(interp, this)?;
    }
    Ok(Value::bool_(false))
}

/// `isolation_level` setter.
pub(super) fn set_isolation_level(
    interp: &mut Interpreter,
    this: &Value,
    value: &Value,
) -> Result<()> {
    let conn = initialized(this)?;
    if value.is_none() {
        conn.isolation_level.set(None);
        // Execute a COMMIT to re-enable autocommit mode.
        return commit(interp, this);
    }
    let level = isolation_level(value)?;
    conn.isolation_level.set(level);
    Ok(())
}

/// `autocommit` getter.
pub(super) fn get_autocommit(this: &Value) -> Result<Value> {
    let (conn, _) = checked(this)?;
    Ok(match conn.autocommit.get() {
        Autocommit::Enabled => Value::bool_(true),
        Autocommit::Disabled => Value::bool_(false),
        Autocommit::Legacy => Value::int(LEGACY_TRANSACTION_CONTROL),
    })
}

/// `autocommit` setter.
pub(super) fn set_autocommit(interp: &mut Interpreter, this: &Value, value: &Value) -> Result<()> {
    let (conn, _) = checked(this)?;
    let mode = autocommit_mode(value)?;
    conn.autocommit.set(mode);
    match mode {
        Autocommit::Enabled if conn.in_transaction() => conn.exec_stmt(interp, "COMMIT"),
        Autocommit::Disabled if !conn.in_transaction() => conn.exec_stmt(interp, "BEGIN"),
        _ => Ok(()),
    }
}

fn name_arg(fname: &str, arg: &str, value: Option<Value>) -> Result<String> {
    match value {
        Some(value) => c_str(fname, arg, &value),
        None => Ok("main".to_string()),
    }
}

fn c_string(text: &str) -> Result<CString> {
    CString::new(text).map_err(|_| args::value_error("embedded null character"))
}

/// `Connection.create_function(name, narg, func, *, deterministic=False)`.
pub(super) fn create_function(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "create_function",
        params: &["name", "narg", "func", "deterministic"],
        posonly: 0,
        required: 3,
        maxpos: 3,
    };
    let mut b = SIG.bind(args)?;
    let name = c_str("create_function", "'name'", &b.req(0))?;
    let narg = c_int(interp, &b.req(1))?;
    let func = b.req(2);
    let deterministic = match b.opt(3) {
        Some(v) => c_bool(interp, &v)?,
        None => false,
    };
    let (_, db) = checked(this)?;
    let mut flags = ffi::SQLITE_UTF8;
    if deterministic {
        flags |= ffi::SQLITE_DETERMINISTIC;
    }
    let c_name = c_string(&name)?;
    // SAFETY: `db` is live; the context is released by `destroy_ctx` (also
    // when registration fails).
    let rc = unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            c_name.as_ptr(),
            narg,
            flags,
            CallbackCtx::boxed(func),
            Some(callbacks::func_callback),
            None,
            None,
            Some(callbacks::destroy_ctx),
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(sqlite_exc(Exc::OperationalError, "Error creating function"));
    }
    Ok(())
}

/// `Connection.create_aggregate(name, n_arg, aggregate_class)`.
pub(super) fn create_aggregate(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "create_aggregate",
        params: &["name", "n_arg", "aggregate_class"],
        posonly: 0,
        required: 3,
        maxpos: 3,
    };
    let mut b = SIG.bind(args)?;
    let name = c_str("create_aggregate", "'name'", &b.req(0))?;
    let narg = c_int(interp, &b.req(1))?;
    let class = b.req(2);
    let (_, db) = checked(this)?;
    let c_name = c_string(&name)?;
    // SAFETY: as in `create_function`.
    let rc = unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            c_name.as_ptr(),
            narg,
            ffi::SQLITE_UTF8,
            CallbackCtx::boxed(class),
            None,
            Some(callbacks::step_callback),
            Some(callbacks::final_callback),
            Some(callbacks::destroy_ctx),
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(sqlite_exc(
            Exc::OperationalError,
            "Error creating aggregate",
        ));
    }
    Ok(())
}

/// `Connection.create_window_function(name, num_params, aggregate_class, /)`.
pub(super) fn create_window_function(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "create_window_function",
        params: &["name", "num_params", "aggregate_class"],
        posonly: 3,
        required: 3,
        maxpos: 3,
    };
    let mut b = SIG.bind(args)?;
    let name = c_str("create_window_function", "1", &b.req(0))?;
    let narg = c_int(interp, &b.req(1))?;
    let class = b.req(2);
    let (_, db) = checked(this)?;
    let c_name = c_string(&name)?;
    // SAFETY: as in `create_function`.
    let rc = unsafe {
        if class.is_none() {
            ffi::sqlite3_create_window_function(
                db,
                c_name.as_ptr(),
                narg,
                ffi::SQLITE_UTF8,
                ptr::null_mut(),
                None,
                None,
                None,
                None,
                None,
            )
        } else {
            ffi::sqlite3_create_window_function(
                db,
                c_name.as_ptr(),
                narg,
                ffi::SQLITE_UTF8,
                CallbackCtx::boxed(class),
                Some(callbacks::step_callback),
                Some(callbacks::final_callback),
                Some(callbacks::value_callback),
                Some(callbacks::inverse_callback),
                Some(callbacks::destroy_ctx),
            )
        }
    };
    if rc != ffi::SQLITE_OK {
        return Err(sqlite_exc(Exc::ProgrammingError, engine::errstr(rc)));
    }
    Ok(())
}

/// `Connection.create_collation(name, callback, /)`.
pub(super) fn create_collation(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "create_collation",
        params: &["name", "callback"],
        posonly: 2,
        required: 2,
        maxpos: 2,
    };
    let mut b = SIG.bind(args)?;
    let name = c_str("create_collation", "1", &b.req(0))?;
    let callable = b.req(1);
    let (_, db) = checked(this)?;
    let c_name = c_string(&name)?;
    let rc = if callable.is_none() {
        // SAFETY: `db` is live.
        unsafe {
            ffi::sqlite3_create_collation_v2(
                db,
                c_name.as_ptr(),
                ffi::SQLITE_UTF8,
                ptr::null_mut(),
                None,
                None,
            )
        }
    } else {
        if !is_callable(interp, &callable)? {
            return Err(type_error("parameter must be callable"));
        }
        let ctx = CallbackCtx::boxed(callable);
        // SAFETY: `db` is live; SQLite owns `ctx` on success.
        let rc = unsafe {
            ffi::sqlite3_create_collation_v2(
                db,
                c_name.as_ptr(),
                ffi::SQLITE_UTF8,
                ctx,
                Some(callbacks::collation_callback),
                Some(callbacks::destroy_ctx),
            )
        };
        if rc != ffi::SQLITE_OK {
            // The destructor is not called when registration fails.
            // SAFETY: `ctx` is still ours.
            unsafe { callbacks::destroy_ctx(ctx) };
        }
        rc
    };
    if rc != ffi::SQLITE_OK {
        return Err(db_error_or(interp, db, rc));
    }
    Ok(())
}

pub(super) fn is_callable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let builtins = interp.load_module("builtins")?;
    let callable = interp.get_attr(&builtins, "callable")?;
    let result = call(interp, callable, std::slice::from_ref(value))?;
    interp.truthy_value(&result)
}

/// A fresh hook context and the pointer SQLite receives for it.  The caller
/// registers the pointer first and only then stores the box in its slot, so
/// the previous context is dropped after SQLite stopped referring to it
/// (`set_callback_context`).
fn new_ctx(callable: Value) -> (Box<CallbackCtx>, *mut c_void) {
    let mut boxed = Box::new(CallbackCtx { callable });
    let ptr = std::ptr::addr_of_mut!(*boxed).cast::<c_void>();
    (boxed, ptr)
}

/// `Connection.set_authorizer(authorizer_callback)`.
pub(super) fn set_authorizer(this: &Value, args: &[ExpandedCallArg]) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "set_authorizer",
        params: &["authorizer_callback"],
        posonly: 0,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let callable = b.req(0);
    let (conn, db) = checked(this)?;
    let rc = if callable.is_none() {
        // SAFETY: `db` is live.
        let rc = unsafe { ffi::sqlite3_set_authorizer(db, None, ptr::null_mut()) };
        conn.authorizer_ctx.borrow_mut().take();
        rc
    } else {
        let (boxed, ptr) = new_ctx(callable);
        // SAFETY: `db` is live; `ptr` stays valid while stored in the slot.
        let rc =
            unsafe { ffi::sqlite3_set_authorizer(db, Some(callbacks::authorizer_callback), ptr) };
        drop(conn.authorizer_ctx.replace(Some(boxed)));
        rc
    };
    if rc != ffi::SQLITE_OK {
        // SAFETY: `db` is live.
        unsafe { ffi::sqlite3_set_authorizer(db, None, ptr::null_mut()) };
        conn.authorizer_ctx.borrow_mut().take();
        return Err(sqlite_exc(
            Exc::OperationalError,
            "Error setting authorizer callback",
        ));
    }
    Ok(())
}

/// `Connection.set_progress_handler(progress_handler, n)`.
pub(super) fn set_progress_handler(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "set_progress_handler",
        params: &["progress_handler", "n"],
        posonly: 0,
        required: 2,
        maxpos: 2,
    };
    let mut b = SIG.bind(args)?;
    let callable = b.req(0);
    let n = c_int(interp, &b.req(1))?;
    let (conn, db) = checked(this)?;
    if callable.is_none() {
        // SAFETY: `db` is live.
        unsafe { ffi::sqlite3_progress_handler(db, 0, None, ptr::null_mut()) };
        conn.progress_ctx.borrow_mut().take();
    } else {
        let (boxed, ptr) = new_ctx(callable);
        // SAFETY: `db` is live; `ptr` stays valid while stored in the slot.
        unsafe { ffi::sqlite3_progress_handler(db, n, Some(callbacks::progress_callback), ptr) };
        drop(conn.progress_ctx.replace(Some(boxed)));
    }
    Ok(())
}

/// `Connection.set_trace_callback(trace_callback)`.
pub(super) fn set_trace_callback(this: &Value, args: &[ExpandedCallArg]) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "set_trace_callback",
        params: &["trace_callback"],
        posonly: 0,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let callable = b.req(0);
    let (conn, db) = checked(this)?;
    if callable.is_none() {
        // SAFETY: `db` is live.
        unsafe { ffi::sqlite3_trace_v2(db, ffi::SQLITE_TRACE_STMT as _, None, ptr::null_mut()) };
        conn.trace_ctx.borrow_mut().take();
    } else {
        let (boxed, ptr) = new_ctx(callable);
        // SAFETY: `db` is live; `ptr` stays valid while stored in the slot.
        unsafe {
            ffi::sqlite3_trace_v2(
                db,
                ffi::SQLITE_TRACE_STMT as _,
                Some(callbacks::trace_callback),
                ptr,
            )
        };
        drop(conn.trace_ctx.replace(Some(boxed)));
    }
    Ok(())
}

/// `Connection.enable_load_extension(enable, /)`.
pub(super) fn enable_load_extension(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "enable_load_extension",
        params: &["enable"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let onoff = c_int(interp, &b.req(0))? != 0;
    interp.emit_audit_event(
        "sqlite3.enable_load_extension",
        &[this.clone(), Value::bool_(onoff)],
    )?;
    let (_, db) = checked(this)?;
    // SAFETY: `db` is live.
    let rc = unsafe { ffi::sqlite3_enable_load_extension(db, c_int::from(onoff)) };
    if rc != ffi::SQLITE_OK {
        return Err(sqlite_exc(
            Exc::OperationalError,
            "Error enabling load extension",
        ));
    }
    Ok(())
}

/// `Connection.load_extension(name, /, *, entrypoint=None)`.
pub(super) fn load_extension(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "load_extension",
        params: &["name", "entrypoint"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let name = c_str("load_extension", "1", &b.req(0))?;
    let entrypoint = match b.opt(1) {
        Some(v) if !v.is_none() => Some(c_str("load_extension", "'entrypoint'", &v)?),
        _ => None,
    };
    interp.emit_audit_event(
        "sqlite3.load_extension",
        &[this.clone(), Value::string(&name)],
    )?;
    let (_, db) = checked(this)?;
    let c_name = c_string(&name)?;
    let c_entry = entrypoint.as_deref().map(c_string).transpose()?;
    let mut errmsg: *mut c_char = ptr::null_mut();
    // SAFETY: `db` is live; strings are NUL-terminated.
    let rc = unsafe {
        ffi::sqlite3_load_extension(
            db,
            c_name.as_ptr(),
            c_entry.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            &mut errmsg,
        )
    };
    if rc != 0 {
        let msg = engine::cstr_lossy(errmsg).into_owned();
        // SAFETY: `errmsg` was allocated by SQLite.
        unsafe { ffi::sqlite3_free(errmsg.cast::<c_void>()) };
        return Err(sqlite_exc(Exc::OperationalError, msg));
    }
    Ok(())
}

/// `Connection.setlimit(category, limit, /)` / `getlimit(category, /)`.
pub(super) fn limit(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
    set: bool,
) -> Result<Value> {
    const GET: Clinic = Clinic {
        fname: "getlimit",
        params: &["category"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    const SET: Clinic = Clinic {
        fname: "setlimit",
        params: &["category", "limit"],
        posonly: 2,
        required: 2,
        maxpos: 2,
    };
    let mut b = if set {
        SET.bind(args)?
    } else {
        GET.bind(args)?
    };
    let category = c_int(interp, &b.req(0))?;
    let new_limit = if set { c_int(interp, &b.req(1))? } else { -1 };
    let (_, db) = checked(this)?;
    // SAFETY: `db` is live.
    let old = unsafe { ffi::sqlite3_limit(db, category, new_limit) };
    if old < 0 {
        return Err(sqlite_exc(
            Exc::ProgrammingError,
            "'category' is out of bounds",
        ));
    }
    Ok(Value::int(i64::from(old)))
}

/// `is_int_config`.
fn is_int_config(op: c_int) -> bool {
    matches!(
        op,
        ffi::SQLITE_DBCONFIG_ENABLE_FKEY
            | ffi::SQLITE_DBCONFIG_ENABLE_TRIGGER
            | ffi::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER
            | ffi::SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION
            | ffi::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE
            | ffi::SQLITE_DBCONFIG_ENABLE_QPSG
            | ffi::SQLITE_DBCONFIG_TRIGGER_EQP
            | ffi::SQLITE_DBCONFIG_RESET_DATABASE
            | ffi::SQLITE_DBCONFIG_DEFENSIVE
            | ffi::SQLITE_DBCONFIG_WRITABLE_SCHEMA
            | ffi::SQLITE_DBCONFIG_DQS_DDL
            | ffi::SQLITE_DBCONFIG_DQS_DML
            | ffi::SQLITE_DBCONFIG_LEGACY_ALTER_TABLE
            | ffi::SQLITE_DBCONFIG_ENABLE_VIEW
            | ffi::SQLITE_DBCONFIG_LEGACY_FILE_FORMAT
            | ffi::SQLITE_DBCONFIG_TRUSTED_SCHEMA
    )
}

/// `Connection.setconfig(op, enable=True, /)` / `getconfig(op, /)`.
pub(super) fn config(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
    set: bool,
) -> Result<Value> {
    const GET: Clinic = Clinic {
        fname: "getconfig",
        params: &["op"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    const SET: Clinic = Clinic {
        fname: "setconfig",
        params: &["op", "enable"],
        posonly: 2,
        required: 1,
        maxpos: 2,
    };
    let mut b = if set {
        SET.bind(args)?
    } else {
        GET.bind(args)?
    };
    let op = c_int(interp, &b.req(0))?;
    let enable = if set {
        match b.opt(1) {
            Some(v) => c_bool(interp, &v)?,
            None => true,
        }
    } else {
        false
    };
    if !is_int_config(op) {
        return Err(args::value_error(format!("unknown config 'op': {op}")));
    }
    let (_, db) = checked(this)?;
    let mut actual: c_int = 0;
    let request: c_int = if set { c_int::from(enable) } else { -1 };
    // SAFETY: `db` is live; integer configs take (int, int*).
    let rc = unsafe { ffi::sqlite3_db_config(db, op, request, &mut actual as *mut c_int) };
    if rc != ffi::SQLITE_OK {
        return Err(db_error_or(interp, db, rc));
    }
    if set {
        if c_int::from(enable) != actual {
            return Err(sqlite_exc(Exc::OperationalError, "Unable to set config"));
        }
        return Ok(Value::none());
    }
    Ok(Value::bool_(actual != 0))
}

/// `PRAGMA "<schema>".page_count`, or `None` when the schema does not exist
/// or the pragma cannot be evaluated.
fn schema_page_count(db: *mut ffi::sqlite3, schema: &str) -> Option<i64> {
    let sql = CString::new(format!(
        "PRAGMA \"{}\".page_count",
        schema.replace('"', "\"\"")
    ))
    .ok()?;
    let mut stmt: *mut ffi::sqlite3_stmt = ptr::null_mut();
    // SAFETY: `db` is live and `sql` is NUL-terminated.
    let rc = unsafe { ffi::sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut stmt, ptr::null_mut()) };
    if rc != ffi::SQLITE_OK || stmt.is_null() {
        return None;
    }
    // SAFETY: `stmt` is a prepared statement that is finalized exactly once.
    unsafe {
        let count = (ffi::sqlite3_step(stmt) == ffi::SQLITE_ROW)
            .then(|| ffi::sqlite3_column_int64(stmt, 0));
        ffi::sqlite3_finalize(stmt);
        count
    }
}

/// `Connection.serialize(*, name='main')`.
pub(super) fn serialize(this: &Value, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "serialize",
        params: &["name"],
        posonly: 0,
        required: 0,
        maxpos: 0,
    };
    let mut b = SIG.bind(args)?;
    let name = name_arg("serialize", "'name'", b.opt(0))?;
    let (_, db) = checked(this)?;
    let c_name = c_string(&name)?;
    // Older SQLite releases (the 3.45 CPython 3.12.3 ships with) return NULL
    // for a database without any page, which CPython reports as an error.
    // The bundled SQLite materializes an empty page 1 instead, and does so as
    // a side effect, so look at the page count before serializing.
    if schema_page_count(db, &name) == Some(0) {
        return Err(sqlite_exc(
            Exc::OperationalError,
            format!("unable to serialize '{name}'"),
        ));
    }
    let mut size: ffi::sqlite3_int64 = 0;
    let mut flags = ffi::SQLITE_SERIALIZE_NOCOPY as std::ffi::c_uint;
    // SAFETY: `db` is live.
    let mut data = unsafe { ffi::sqlite3_serialize(db, c_name.as_ptr(), &mut size, flags) };
    if data.is_null() {
        flags = 0;
        // SAFETY: as above.
        data = unsafe { ffi::sqlite3_serialize(db, c_name.as_ptr(), &mut size, flags) };
    }
    if data.is_null() {
        return Err(sqlite_exc(
            Exc::OperationalError,
            format!("unable to serialize '{name}'"),
        ));
    }
    // SAFETY: `data` holds `size` bytes.
    let bytes = unsafe { engine::raw_bytes(data.cast::<c_void>(), size as c_int) }.to_vec();
    if flags == 0 {
        // SAFETY: a copying serialization is owned by the caller.
        unsafe { ffi::sqlite3_free(data.cast::<c_void>()) };
    }
    Ok(Value::bytes(bytes))
}

/// `Connection.deserialize(data, /, *, name='main')`.
pub(super) fn deserialize(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "deserialize",
        params: &["data", "name"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let data = b.req(0);
    let bytes = if let Some(text) = str_text(&data) {
        text.into_bytes()
    } else {
        match engine::classify(interp, &data)? {
            engine::SqlValue::Blob(bytes) => bytes,
            _ => {
                return Err(type_error(format!(
                    "deserialize() argument 1 must be a bytes-like object or str, not {}",
                    crate::interpreter::value_type_name_str(&data)
                )));
            }
        }
    };
    let name = name_arg("deserialize", "'name'", b.opt(1))?;
    let (_, db) = checked(this)?;
    let c_name = c_string(&name)?;
    let size = bytes.len() as ffi::sqlite3_int64;
    // SAFETY: allocation handed to SQLite with FREEONCLOSE.
    let buf = unsafe { ffi::sqlite3_malloc64(bytes.len().max(1) as u64) }.cast::<u8>();
    if buf.is_null() {
        return Err(PyError::named("MemoryError", String::new()));
    }
    // SAFETY: `buf` holds at least `bytes.len()` bytes.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len()) };
    let flags = (ffi::SQLITE_DESERIALIZE_FREEONCLOSE | ffi::SQLITE_DESERIALIZE_RESIZEABLE)
        as std::ffi::c_uint;
    // SAFETY: `db` is live; SQLite takes ownership of `buf` (even on error).
    let rc = unsafe { ffi::sqlite3_deserialize(db, c_name.as_ptr(), buf, size, size, flags) };
    if rc != ffi::SQLITE_OK {
        return Err(db_error_or(interp, db, rc));
    }
    Ok(())
}

/// `Connection.backup(target, *, pages=-1, progress=None, name='main',
/// sleep=0.25)`.
pub(super) fn backup(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "backup",
        params: &["target", "pages", "progress", "name", "sleep"],
        posonly: 0,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let target = b.req(0);
    if !is_connection(&target)? {
        return Err(args::arg_type_error(
            "backup",
            "'target'",
            "sqlite3.Connection",
            &target,
        ));
    }
    let mut pages = match b.opt(1) {
        Some(v) => c_int(interp, &v)?,
        None => -1,
    };
    let progress = b.opt(2).unwrap_or_else(Value::none);
    let name = name_arg("backup", "'name'", b.opt(3))?;
    let sleep = match b.opt(4) {
        Some(v) => c_double(interp, &v)?,
        None => 0.25,
    };
    let sleep_ms = (sleep * 1000.0) as c_int;
    let (_, src_db) = checked(this)?;
    let (target_conn, dst_db) = checked_open(&target)?;
    let _ = target_conn;
    if this.is_identical_to(&target) {
        return Err(args::value_error(
            "target cannot be the same connection instance",
        ));
    }
    if !progress.is_none() && !is_callable(interp, &progress)? {
        return Err(type_error("progress argument must be a callable"));
    }
    if pages == 0 {
        pages = -1;
    }
    let c_name = c_string(&name)?;
    // SAFETY: both handles are live.
    let handle =
        unsafe { ffi::sqlite3_backup_init(dst_db, c"main".as_ptr(), src_db, c_name.as_ptr()) };
    if handle.is_null() {
        return Err(db_error_or(interp, dst_db, ffi::SQLITE_ERROR));
    }
    loop {
        // SAFETY: `handle` is the live backup.
        let rc = unsafe { ffi::sqlite3_backup_step(handle, pages) };
        if !progress.is_none() {
            // SAFETY: as above.
            let (remaining, pagecount) = unsafe {
                (
                    ffi::sqlite3_backup_remaining(handle),
                    ffi::sqlite3_backup_pagecount(handle),
                )
            };
            let outcome = call(
                interp,
                progress.clone(),
                &[
                    Value::int(i64::from(rc)),
                    Value::int(i64::from(remaining)),
                    Value::int(i64::from(pagecount)),
                ],
            );
            if let Err(err) = outcome {
                // SAFETY: as above.
                unsafe { ffi::sqlite3_backup_finish(handle) };
                return Err(err);
            }
        }
        if rc == ffi::SQLITE_BUSY || rc == ffi::SQLITE_LOCKED {
            // SAFETY: plain sleep.
            unsafe { ffi::sqlite3_sleep(sleep_ms) };
        }
        if !(rc == ffi::SQLITE_OK || rc == ffi::SQLITE_BUSY || rc == ffi::SQLITE_LOCKED) {
            break;
        }
    }
    // SAFETY: as above.
    let rc = unsafe { ffi::sqlite3_backup_finish(handle) };
    if rc != ffi::SQLITE_OK {
        return Err(db_error_or(interp, dst_db, rc));
    }
    Ok(())
}

/// `Connection.interrupt()`.
pub(super) fn interrupt(this: &Value) -> Result<()> {
    let (_, db) = checked_open(this)?;
    // SAFETY: `db` is live.
    unsafe { ffi::sqlite3_interrupt(db) };
    Ok(())
}

/// `Connection.iterdump()`.
pub(super) fn iterdump(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    checked_open(this)?;
    let dump = interp.load_module("sqlite3.dump")?;
    let iterdump = interp.get_attr(&dump, "_iterdump")?;
    interp.call_function_expanded(iterdump, &[pos(this.clone())])
}

/// `Connection.__call__(sql)`: a prepared `sqlite3.Statement`.
pub(super) fn call_statement(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (conn, _) = checked(this)?;
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(
            "sqlite3.Connection() takes no keyword arguments",
        ));
    }
    if args.len() != 1 {
        return Err(type_error(format!(
            "function takes exactly 1 argument ({} given)",
            args.len()
        )));
    }
    let Some(sql) = str_text(&args[0].value) else {
        return Err(type_error(format!(
            "argument 1 must be str, not {}",
            crate::interpreter::value_type_name_str(&args[0].value)
        )));
    };
    let statement = statement_create(interp, &conn, &sql)?;
    let st = state()?;
    let instance = super::new_instance(&st.statement_type);
    set_native_state(
        &instance,
        super::StatementState {
            _statement: statement,
        },
    )?;
    Ok(instance)
}
