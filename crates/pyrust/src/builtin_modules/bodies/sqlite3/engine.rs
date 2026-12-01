//! Shared `_sqlite3` plumbing: per-GIL module state, the SQLite result-code
//! tables, `_pysqlite_seterror`, value conversion between SQLite and Python,
//! and the bridge that lets SQLite's C callbacks reach the running
//! interpreter (`Modules/_sqlite/module.c`, `util.c`).

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::rc::Rc;

use rusqlite::ffi;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, instantiate_exception,
    lookup_value_special_method, value_type_name_str,
};
use crate::value::{PyClass, Value, ValueKind};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

#[inline]
pub(super) fn pos(value: Value) -> ExpandedCallArg {
    ExpandedCallArg { name: None, value }
}

/// Call `callee(*positional)`.
pub(super) fn call(interp: &mut Interpreter, callee: Value, positional: &[Value]) -> Result<Value> {
    let args: Vec<ExpandedCallArg> = positional.iter().cloned().map(pos).collect();
    interp.call_function_expanded(callee, &args)
}

// ── Module state ─────────────────────────────────────────────────────────────

/// The DB-API exception classes, in `pysqlite_state` order.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Exc {
    Warning = 0,
    Error,
    InterfaceError,
    DatabaseError,
    DataError,
    OperationalError,
    IntegrityError,
    InternalError,
    ProgrammingError,
    NotSupportedError,
}

/// The exception class names, indexed by [`Exc`].
pub(super) const EXC_NAMES: [&str; 10] = [
    "Warning",
    "Error",
    "InterfaceError",
    "DatabaseError",
    "DataError",
    "OperationalError",
    "IntegrityError",
    "InternalError",
    "ProgrammingError",
    "NotSupportedError",
];

/// `pysqlite_state`: the objects every `_sqlite3` entry point needs.
#[derive(Clone)]
pub(super) struct ModState {
    pub(super) exceptions: Vec<ClassRc>,
    pub(super) connection_type: ClassRc,
    pub(super) cursor_type: ClassRc,
    pub(super) row_type: ClassRc,
    pub(super) blob_type: ClassRc,
    pub(super) prepare_protocol: ClassRc,
    pub(super) statement_type: ClassRc,
    /// `sqlite3.adapters` (`psyco_adapters`).
    pub(super) adapters: Value,
    /// `sqlite3.converters`.
    pub(super) converters: Value,
    /// The `text_factory` fast paths: the builtin `str`, `bytes` and
    /// `bytearray` types.
    pub(super) str_type: Value,
    pub(super) bytes_type: Value,
    pub(super) bytearray_type: Value,
}

// (a) Why per-GIL storage: `PyClass` / `Value` are `!Send + !Sync`, and the
//     module state (exception classes, object types, adapter / converter
//     registries, `BaseTypeAdapted`, `enable_callback_tracebacks`) must be
//     reachable from connection and cursor objects and from SQLite's C
//     callbacks without a module reference, exactly like CPython's
//     per-module `pysqlite_state`.
// (b) Multi-interpreter / multi-threaded impact: interpreters on one GIL
//     group share the most recently imported generation; live connections
//     keep working with the objects they were created with.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<ModState>> = const { RefCell::new(None) };
    /// `state->BaseTypeAdapted`: an adapter was registered for `int`,
    /// `float`, `str` or `bytearray`, so even exact instances must be adapted.
    static BASE_TYPE_ADAPTED: Cell<bool> = const { Cell::new(false) };
    /// `state->enable_callback_tracebacks`.
    static CALLBACK_TRACEBACKS: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn install_state(state: ModState) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
    BASE_TYPE_ADAPTED.with(|flag| flag.set(false));
    CALLBACK_TRACEBACKS.with(|flag| flag.set(false));
}

pub(super) fn state() -> Result<ModState> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("sqlite3 is not initialised".to_string()))
}

pub(super) fn with_state<R>(f: impl FnOnce(&ModState) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(f)
            .ok_or_else(|| PyError::runtime("sqlite3 is not initialised".to_string()))
    })
}

pub(super) fn base_type_adapted() -> bool {
    BASE_TYPE_ADAPTED.with(Cell::get)
}

pub(super) fn set_base_type_adapted() {
    BASE_TYPE_ADAPTED.with(|flag| flag.set(true));
}

pub(super) fn callback_tracebacks() -> bool {
    CALLBACK_TRACEBACKS.with(Cell::get)
}

pub(super) fn set_callback_tracebacks(enable: bool) {
    CALLBACK_TRACEBACKS.with(|flag| flag.set(enable));
}

pub(super) fn exc_class(kind: Exc) -> Result<ClassRc> {
    with_state(|st| Rc::clone(&st.exceptions[kind as usize]))
}

/// `PyErr_SetString(state->X, msg)`.
pub(super) fn sqlite_exc(kind: Exc, msg: impl Into<String>) -> PyError {
    match exc_class(kind) {
        Ok(cls) => PyError::raised(instantiate_exception(cls, vec![Value::string(msg.into())])),
        Err(err) => err,
    }
}

// ── Result codes ─────────────────────────────────────────────────────────────

/// `error_codes[]` of `module.c`, in CPython's registration order: the
/// module constants and the names `sqlite_errorname` reports.
pub(super) const ERROR_CODES: &[(&str, c_int)] = &[
    ("SQLITE_ABORT", ffi::SQLITE_ABORT),
    ("SQLITE_AUTH", ffi::SQLITE_AUTH),
    ("SQLITE_BUSY", ffi::SQLITE_BUSY),
    ("SQLITE_CANTOPEN", ffi::SQLITE_CANTOPEN),
    ("SQLITE_CONSTRAINT", ffi::SQLITE_CONSTRAINT),
    ("SQLITE_CORRUPT", ffi::SQLITE_CORRUPT),
    ("SQLITE_DONE", ffi::SQLITE_DONE),
    ("SQLITE_EMPTY", ffi::SQLITE_EMPTY),
    ("SQLITE_ERROR", ffi::SQLITE_ERROR),
    ("SQLITE_FORMAT", ffi::SQLITE_FORMAT),
    ("SQLITE_FULL", ffi::SQLITE_FULL),
    ("SQLITE_INTERNAL", ffi::SQLITE_INTERNAL),
    ("SQLITE_INTERRUPT", ffi::SQLITE_INTERRUPT),
    ("SQLITE_IOERR", ffi::SQLITE_IOERR),
    ("SQLITE_LOCKED", ffi::SQLITE_LOCKED),
    ("SQLITE_MISMATCH", ffi::SQLITE_MISMATCH),
    ("SQLITE_MISUSE", ffi::SQLITE_MISUSE),
    ("SQLITE_NOLFS", ffi::SQLITE_NOLFS),
    ("SQLITE_NOMEM", ffi::SQLITE_NOMEM),
    ("SQLITE_NOTADB", ffi::SQLITE_NOTADB),
    ("SQLITE_NOTFOUND", ffi::SQLITE_NOTFOUND),
    ("SQLITE_OK", ffi::SQLITE_OK),
    ("SQLITE_PERM", ffi::SQLITE_PERM),
    ("SQLITE_PROTOCOL", ffi::SQLITE_PROTOCOL),
    ("SQLITE_RANGE", ffi::SQLITE_RANGE),
    ("SQLITE_READONLY", ffi::SQLITE_READONLY),
    ("SQLITE_ROW", ffi::SQLITE_ROW),
    ("SQLITE_SCHEMA", ffi::SQLITE_SCHEMA),
    ("SQLITE_TOOBIG", ffi::SQLITE_TOOBIG),
    ("SQLITE_NOTICE", ffi::SQLITE_NOTICE),
    ("SQLITE_WARNING", ffi::SQLITE_WARNING),
    // Extended result codes
    ("SQLITE_ABORT_ROLLBACK", ffi::SQLITE_ABORT_ROLLBACK),
    ("SQLITE_BUSY_RECOVERY", ffi::SQLITE_BUSY_RECOVERY),
    ("SQLITE_CANTOPEN_FULLPATH", ffi::SQLITE_CANTOPEN_FULLPATH),
    ("SQLITE_CANTOPEN_ISDIR", ffi::SQLITE_CANTOPEN_ISDIR),
    ("SQLITE_CANTOPEN_NOTEMPDIR", ffi::SQLITE_CANTOPEN_NOTEMPDIR),
    ("SQLITE_CORRUPT_VTAB", ffi::SQLITE_CORRUPT_VTAB),
    ("SQLITE_IOERR_ACCESS", ffi::SQLITE_IOERR_ACCESS),
    ("SQLITE_IOERR_BLOCKED", ffi::SQLITE_IOERR_BLOCKED),
    (
        "SQLITE_IOERR_CHECKRESERVEDLOCK",
        ffi::SQLITE_IOERR_CHECKRESERVEDLOCK,
    ),
    ("SQLITE_IOERR_CLOSE", ffi::SQLITE_IOERR_CLOSE),
    ("SQLITE_IOERR_DELETE", ffi::SQLITE_IOERR_DELETE),
    ("SQLITE_IOERR_DELETE_NOENT", ffi::SQLITE_IOERR_DELETE_NOENT),
    ("SQLITE_IOERR_DIR_CLOSE", ffi::SQLITE_IOERR_DIR_CLOSE),
    ("SQLITE_IOERR_DIR_FSYNC", ffi::SQLITE_IOERR_DIR_FSYNC),
    ("SQLITE_IOERR_FSTAT", ffi::SQLITE_IOERR_FSTAT),
    ("SQLITE_IOERR_FSYNC", ffi::SQLITE_IOERR_FSYNC),
    ("SQLITE_IOERR_LOCK", ffi::SQLITE_IOERR_LOCK),
    ("SQLITE_IOERR_NOMEM", ffi::SQLITE_IOERR_NOMEM),
    ("SQLITE_IOERR_RDLOCK", ffi::SQLITE_IOERR_RDLOCK),
    ("SQLITE_IOERR_READ", ffi::SQLITE_IOERR_READ),
    ("SQLITE_IOERR_SEEK", ffi::SQLITE_IOERR_SEEK),
    ("SQLITE_IOERR_SHMLOCK", ffi::SQLITE_IOERR_SHMLOCK),
    ("SQLITE_IOERR_SHMMAP", ffi::SQLITE_IOERR_SHMMAP),
    ("SQLITE_IOERR_SHMOPEN", ffi::SQLITE_IOERR_SHMOPEN),
    ("SQLITE_IOERR_SHMSIZE", ffi::SQLITE_IOERR_SHMSIZE),
    ("SQLITE_IOERR_SHORT_READ", ffi::SQLITE_IOERR_SHORT_READ),
    ("SQLITE_IOERR_TRUNCATE", ffi::SQLITE_IOERR_TRUNCATE),
    ("SQLITE_IOERR_UNLOCK", ffi::SQLITE_IOERR_UNLOCK),
    ("SQLITE_IOERR_WRITE", ffi::SQLITE_IOERR_WRITE),
    ("SQLITE_LOCKED_SHAREDCACHE", ffi::SQLITE_LOCKED_SHAREDCACHE),
    ("SQLITE_READONLY_CANTLOCK", ffi::SQLITE_READONLY_CANTLOCK),
    ("SQLITE_READONLY_RECOVERY", ffi::SQLITE_READONLY_RECOVERY),
    ("SQLITE_CONSTRAINT_CHECK", ffi::SQLITE_CONSTRAINT_CHECK),
    (
        "SQLITE_CONSTRAINT_COMMITHOOK",
        ffi::SQLITE_CONSTRAINT_COMMITHOOK,
    ),
    (
        "SQLITE_CONSTRAINT_FOREIGNKEY",
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY,
    ),
    (
        "SQLITE_CONSTRAINT_FUNCTION",
        ffi::SQLITE_CONSTRAINT_FUNCTION,
    ),
    ("SQLITE_CONSTRAINT_NOTNULL", ffi::SQLITE_CONSTRAINT_NOTNULL),
    (
        "SQLITE_CONSTRAINT_PRIMARYKEY",
        ffi::SQLITE_CONSTRAINT_PRIMARYKEY,
    ),
    ("SQLITE_CONSTRAINT_TRIGGER", ffi::SQLITE_CONSTRAINT_TRIGGER),
    ("SQLITE_CONSTRAINT_UNIQUE", ffi::SQLITE_CONSTRAINT_UNIQUE),
    ("SQLITE_CONSTRAINT_VTAB", ffi::SQLITE_CONSTRAINT_VTAB),
    ("SQLITE_READONLY_ROLLBACK", ffi::SQLITE_READONLY_ROLLBACK),
    ("SQLITE_IOERR_MMAP", ffi::SQLITE_IOERR_MMAP),
    (
        "SQLITE_NOTICE_RECOVER_ROLLBACK",
        ffi::SQLITE_NOTICE_RECOVER_ROLLBACK,
    ),
    ("SQLITE_NOTICE_RECOVER_WAL", ffi::SQLITE_NOTICE_RECOVER_WAL),
    ("SQLITE_BUSY_SNAPSHOT", ffi::SQLITE_BUSY_SNAPSHOT),
    ("SQLITE_IOERR_GETTEMPPATH", ffi::SQLITE_IOERR_GETTEMPPATH),
    ("SQLITE_WARNING_AUTOINDEX", ffi::SQLITE_WARNING_AUTOINDEX),
    ("SQLITE_CANTOPEN_CONVPATH", ffi::SQLITE_CANTOPEN_CONVPATH),
    ("SQLITE_IOERR_CONVPATH", ffi::SQLITE_IOERR_CONVPATH),
    ("SQLITE_CONSTRAINT_ROWID", ffi::SQLITE_CONSTRAINT_ROWID),
    ("SQLITE_READONLY_DBMOVED", ffi::SQLITE_READONLY_DBMOVED),
    ("SQLITE_AUTH_USER", ffi::SQLITE_AUTH_USER),
    ("SQLITE_IOERR_VNODE", ffi::SQLITE_IOERR_VNODE),
    ("SQLITE_IOERR_AUTH", ffi::SQLITE_IOERR_AUTH),
    (
        "SQLITE_OK_LOAD_PERMANENTLY",
        ffi::SQLITE_OK_LOAD_PERMANENTLY,
    ),
    ("SQLITE_IOERR_BEGIN_ATOMIC", ffi::SQLITE_IOERR_BEGIN_ATOMIC),
    (
        "SQLITE_IOERR_COMMIT_ATOMIC",
        ffi::SQLITE_IOERR_COMMIT_ATOMIC,
    ),
    (
        "SQLITE_IOERR_ROLLBACK_ATOMIC",
        ffi::SQLITE_IOERR_ROLLBACK_ATOMIC,
    ),
    (
        "SQLITE_ERROR_MISSING_COLLSEQ",
        ffi::SQLITE_ERROR_MISSING_COLLSEQ,
    ),
    ("SQLITE_ERROR_RETRY", ffi::SQLITE_ERROR_RETRY),
    ("SQLITE_READONLY_CANTINIT", ffi::SQLITE_READONLY_CANTINIT),
    ("SQLITE_READONLY_DIRECTORY", ffi::SQLITE_READONLY_DIRECTORY),
    ("SQLITE_CORRUPT_SEQUENCE", ffi::SQLITE_CORRUPT_SEQUENCE),
    ("SQLITE_LOCKED_VTAB", ffi::SQLITE_LOCKED_VTAB),
    ("SQLITE_CANTOPEN_DIRTYWAL", ffi::SQLITE_CANTOPEN_DIRTYWAL),
    ("SQLITE_ERROR_SNAPSHOT", ffi::SQLITE_ERROR_SNAPSHOT),
    ("SQLITE_CANTOPEN_SYMLINK", ffi::SQLITE_CANTOPEN_SYMLINK),
    ("SQLITE_CONSTRAINT_PINNED", ffi::SQLITE_CONSTRAINT_PINNED),
    ("SQLITE_OK_SYMLINK", ffi::SQLITE_OK_SYMLINK),
    ("SQLITE_BUSY_TIMEOUT", ffi::SQLITE_BUSY_TIMEOUT),
    ("SQLITE_CORRUPT_INDEX", ffi::SQLITE_CORRUPT_INDEX),
    ("SQLITE_IOERR_DATA", ffi::SQLITE_IOERR_DATA),
    ("SQLITE_IOERR_CORRUPTFS", ffi::SQLITE_IOERR_CORRUPTFS),
];

/// The module integer constants registered after `PARSE_DECLTYPES` /
/// `PARSE_COLNAMES` (`add_integer_constants`), in CPython's order.
pub(super) const OTHER_CONSTANTS: &[(&str, c_int)] = &[
    ("SQLITE_DENY", ffi::SQLITE_DENY),
    ("SQLITE_IGNORE", ffi::SQLITE_IGNORE),
    ("SQLITE_CREATE_INDEX", ffi::SQLITE_CREATE_INDEX),
    ("SQLITE_CREATE_TABLE", ffi::SQLITE_CREATE_TABLE),
    ("SQLITE_CREATE_TEMP_INDEX", ffi::SQLITE_CREATE_TEMP_INDEX),
    ("SQLITE_CREATE_TEMP_TABLE", ffi::SQLITE_CREATE_TEMP_TABLE),
    (
        "SQLITE_CREATE_TEMP_TRIGGER",
        ffi::SQLITE_CREATE_TEMP_TRIGGER,
    ),
    ("SQLITE_CREATE_TEMP_VIEW", ffi::SQLITE_CREATE_TEMP_VIEW),
    ("SQLITE_CREATE_TRIGGER", ffi::SQLITE_CREATE_TRIGGER),
    ("SQLITE_CREATE_VIEW", ffi::SQLITE_CREATE_VIEW),
    ("SQLITE_DELETE", ffi::SQLITE_DELETE),
    ("SQLITE_DROP_INDEX", ffi::SQLITE_DROP_INDEX),
    ("SQLITE_DROP_TABLE", ffi::SQLITE_DROP_TABLE),
    ("SQLITE_DROP_TEMP_INDEX", ffi::SQLITE_DROP_TEMP_INDEX),
    ("SQLITE_DROP_TEMP_TABLE", ffi::SQLITE_DROP_TEMP_TABLE),
    ("SQLITE_DROP_TEMP_TRIGGER", ffi::SQLITE_DROP_TEMP_TRIGGER),
    ("SQLITE_DROP_TEMP_VIEW", ffi::SQLITE_DROP_TEMP_VIEW),
    ("SQLITE_DROP_TRIGGER", ffi::SQLITE_DROP_TRIGGER),
    ("SQLITE_DROP_VIEW", ffi::SQLITE_DROP_VIEW),
    ("SQLITE_INSERT", ffi::SQLITE_INSERT),
    ("SQLITE_PRAGMA", ffi::SQLITE_PRAGMA),
    ("SQLITE_READ", ffi::SQLITE_READ),
    ("SQLITE_SELECT", ffi::SQLITE_SELECT),
    ("SQLITE_TRANSACTION", ffi::SQLITE_TRANSACTION),
    ("SQLITE_UPDATE", ffi::SQLITE_UPDATE),
    ("SQLITE_ATTACH", ffi::SQLITE_ATTACH),
    ("SQLITE_DETACH", ffi::SQLITE_DETACH),
    ("SQLITE_ALTER_TABLE", ffi::SQLITE_ALTER_TABLE),
    ("SQLITE_REINDEX", ffi::SQLITE_REINDEX),
    ("SQLITE_ANALYZE", ffi::SQLITE_ANALYZE),
    ("SQLITE_CREATE_VTABLE", ffi::SQLITE_CREATE_VTABLE),
    ("SQLITE_DROP_VTABLE", ffi::SQLITE_DROP_VTABLE),
    ("SQLITE_FUNCTION", ffi::SQLITE_FUNCTION),
    ("SQLITE_SAVEPOINT", ffi::SQLITE_SAVEPOINT),
    ("SQLITE_RECURSIVE", ffi::SQLITE_RECURSIVE),
    // Run-time limit categories
    ("SQLITE_LIMIT_LENGTH", ffi::SQLITE_LIMIT_LENGTH),
    ("SQLITE_LIMIT_SQL_LENGTH", ffi::SQLITE_LIMIT_SQL_LENGTH),
    ("SQLITE_LIMIT_COLUMN", ffi::SQLITE_LIMIT_COLUMN),
    ("SQLITE_LIMIT_EXPR_DEPTH", ffi::SQLITE_LIMIT_EXPR_DEPTH),
    (
        "SQLITE_LIMIT_COMPOUND_SELECT",
        ffi::SQLITE_LIMIT_COMPOUND_SELECT,
    ),
    ("SQLITE_LIMIT_VDBE_OP", ffi::SQLITE_LIMIT_VDBE_OP),
    ("SQLITE_LIMIT_FUNCTION_ARG", ffi::SQLITE_LIMIT_FUNCTION_ARG),
    ("SQLITE_LIMIT_ATTACHED", ffi::SQLITE_LIMIT_ATTACHED),
    (
        "SQLITE_LIMIT_LIKE_PATTERN_LENGTH",
        ffi::SQLITE_LIMIT_LIKE_PATTERN_LENGTH,
    ),
    (
        "SQLITE_LIMIT_VARIABLE_NUMBER",
        ffi::SQLITE_LIMIT_VARIABLE_NUMBER,
    ),
    (
        "SQLITE_LIMIT_TRIGGER_DEPTH",
        ffi::SQLITE_LIMIT_TRIGGER_DEPTH,
    ),
    (
        "SQLITE_LIMIT_WORKER_THREADS",
        ffi::SQLITE_LIMIT_WORKER_THREADS,
    ),
    // Database connection configuration options
    (
        "SQLITE_DBCONFIG_ENABLE_FKEY",
        ffi::SQLITE_DBCONFIG_ENABLE_FKEY,
    ),
    (
        "SQLITE_DBCONFIG_ENABLE_TRIGGER",
        ffi::SQLITE_DBCONFIG_ENABLE_TRIGGER,
    ),
    (
        "SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER",
        ffi::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER,
    ),
    (
        "SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION",
        ffi::SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION,
    ),
    (
        "SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE",
        ffi::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
    ),
    (
        "SQLITE_DBCONFIG_ENABLE_QPSG",
        ffi::SQLITE_DBCONFIG_ENABLE_QPSG,
    ),
    (
        "SQLITE_DBCONFIG_TRIGGER_EQP",
        ffi::SQLITE_DBCONFIG_TRIGGER_EQP,
    ),
    (
        "SQLITE_DBCONFIG_RESET_DATABASE",
        ffi::SQLITE_DBCONFIG_RESET_DATABASE,
    ),
    ("SQLITE_DBCONFIG_DEFENSIVE", ffi::SQLITE_DBCONFIG_DEFENSIVE),
    (
        "SQLITE_DBCONFIG_WRITABLE_SCHEMA",
        ffi::SQLITE_DBCONFIG_WRITABLE_SCHEMA,
    ),
    ("SQLITE_DBCONFIG_DQS_DDL", ffi::SQLITE_DBCONFIG_DQS_DDL),
    ("SQLITE_DBCONFIG_DQS_DML", ffi::SQLITE_DBCONFIG_DQS_DML),
    (
        "SQLITE_DBCONFIG_LEGACY_ALTER_TABLE",
        ffi::SQLITE_DBCONFIG_LEGACY_ALTER_TABLE,
    ),
    (
        "SQLITE_DBCONFIG_ENABLE_VIEW",
        ffi::SQLITE_DBCONFIG_ENABLE_VIEW,
    ),
    (
        "SQLITE_DBCONFIG_LEGACY_FILE_FORMAT",
        ffi::SQLITE_DBCONFIG_LEGACY_FILE_FORMAT,
    ),
    (
        "SQLITE_DBCONFIG_TRUSTED_SCHEMA",
        ffi::SQLITE_DBCONFIG_TRUSTED_SCHEMA,
    ),
];

/// `pysqlite_error_name`.
fn error_name(code: c_int) -> &'static str {
    ERROR_CODES
        .iter()
        .find(|(_, value)| *value == code)
        .map_or("unknown", |(name, _)| name)
}

/// `get_exception_class` (primary result code → DB-API exception).
fn exception_for(code: c_int) -> Option<Exc> {
    Some(match code & 0xff {
        ffi::SQLITE_OK => return None,
        ffi::SQLITE_INTERNAL | ffi::SQLITE_NOTFOUND => Exc::InternalError,
        ffi::SQLITE_ERROR
        | ffi::SQLITE_PERM
        | ffi::SQLITE_ABORT
        | ffi::SQLITE_BUSY
        | ffi::SQLITE_LOCKED
        | ffi::SQLITE_READONLY
        | ffi::SQLITE_INTERRUPT
        | ffi::SQLITE_IOERR
        | ffi::SQLITE_FULL
        | ffi::SQLITE_CANTOPEN
        | ffi::SQLITE_PROTOCOL
        | ffi::SQLITE_EMPTY
        | ffi::SQLITE_SCHEMA => Exc::OperationalError,
        ffi::SQLITE_CORRUPT => Exc::DatabaseError,
        ffi::SQLITE_TOOBIG => Exc::DataError,
        ffi::SQLITE_CONSTRAINT | ffi::SQLITE_MISMATCH => Exc::IntegrityError,
        ffi::SQLITE_MISUSE | ffi::SQLITE_RANGE => Exc::InterfaceError,
        _ => Exc::DatabaseError,
    })
}

pub(super) fn cstr_lossy<'a>(p: *const c_char) -> Cow<'a, str> {
    if p.is_null() {
        return Cow::Borrowed("");
    }
    // SAFETY: SQLite hands out NUL-terminated strings that stay valid until
    // the next call on the same object; the caller copies them right away.
    unsafe { CStr::from_ptr(p) }.to_string_lossy()
}

/// `raise_exception`: `kind(msg)` with `sqlite_errorcode` /
/// `sqlite_errorname` attributes.
pub(super) fn raise_with_code(
    interp: &mut Interpreter,
    kind: Exc,
    code: c_int,
    msg: &str,
) -> PyError {
    let cls = match exc_class(kind) {
        Ok(cls) => cls,
        Err(err) => return err,
    };
    let exc = instantiate_exception(cls, vec![Value::string(msg)]);
    if let Err(err) =
        interp.assign_attr(exc.clone(), "sqlite_errorcode", Value::int(i64::from(code)))
    {
        return err;
    }
    if let Err(err) = interp.assign_attr(
        exc.clone(),
        "sqlite_errorname",
        Value::string(error_name(code)),
    ) {
        return err;
    }
    PyError::raised(exc)
}

/// `_pysqlite_seterror(state, db)`: the error SQLite reports for `db`, or
/// `None` when its error code is `SQLITE_OK`.
pub(super) fn db_error(interp: &mut Interpreter, db: *mut ffi::sqlite3) -> Option<PyError> {
    // SAFETY: `db` is a live (possibly zombie) connection handle.
    let errcode = unsafe { ffi::sqlite3_errcode(db) };
    let kind = exception_for(errcode)?;
    if errcode & 0xff == ffi::SQLITE_NOMEM {
        return Some(PyError::named("MemoryError", String::new()));
    }
    // SAFETY: as above.
    let extended = unsafe { ffi::sqlite3_extended_errcode(db) };
    // SAFETY: as above; `sqlite3_errmsg` never returns NULL for a live handle.
    let msg = cstr_lossy(unsafe { ffi::sqlite3_errmsg(db) }).into_owned();
    Some(raise_with_code(interp, kind, extended, &msg))
}

/// [`db_error`] for a call known to have failed.
pub(super) fn db_error_or(interp: &mut Interpreter, db: *mut ffi::sqlite3, rc: c_int) -> PyError {
    db_error(interp, db).unwrap_or_else(|| {
        let kind = exception_for(rc).unwrap_or(Exc::DatabaseError);
        // SAFETY: `sqlite3_errstr` returns a static string for any code.
        let msg = cstr_lossy(unsafe { ffi::sqlite3_errstr(rc) }).into_owned();
        raise_with_code(interp, kind, rc, &msg)
    })
}

/// `sqlite3_errstr(rc)`.
pub(super) fn errstr(rc: c_int) -> String {
    // SAFETY: `sqlite3_errstr` returns a static string for any code.
    cstr_lossy(unsafe { ffi::sqlite3_errstr(rc) }).into_owned()
}

// ── Callback bridge ──────────────────────────────────────────────────────────

// (a) Why `thread_local!` here: SQLite invokes its callbacks synchronously on
//     the OS thread that called into it, so the interpreter driving that call
//     and the exception a callback leaves behind (CPython's per-thread
//     `PyErr_Occurred()` state) are per-OS-thread, not per-GIL-group, facts.
// (b) Multi-interpreter / multi-threaded impact: each OS thread sees only the
//     interpreter it is itself running; a callback that releases the GIL
//     cannot observe another thread's pointer.
thread_local! {
    static ACTIVE_INTERP: Cell<*mut Interpreter> = const { Cell::new(ptr::null_mut()) };
    static PENDING_ERROR: RefCell<Option<PyError>> = const { RefCell::new(None) };
}

struct InterpScope {
    prev: *mut Interpreter,
}

impl Drop for InterpScope {
    fn drop(&mut self) {
        ACTIVE_INTERP.with(|cell| cell.set(self.prev));
    }
}

/// Run `f` (a call into SQLite that may invoke Python callbacks) with
/// `interp` reachable from those callbacks.
pub(super) fn with_callbacks<R>(interp: &mut Interpreter, f: impl FnOnce() -> R) -> R {
    let prev = ACTIVE_INTERP.with(|cell| cell.replace(interp as *mut Interpreter));
    let _scope = InterpScope { prev };
    f()
}

/// Run `f` with the interpreter of the enclosing [`with_callbacks`] scope.
pub(super) fn with_interp<R>(f: impl FnOnce(&mut Interpreter) -> R) -> Option<R> {
    let ptr = ACTIVE_INTERP.with(Cell::get);
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `with_callbacks` published `ptr` from a live `&mut Interpreter`
    // whose owner is blocked inside SQLite for the duration of the scope, so
    // this is the only live access to it.
    Some(f(unsafe { &mut *ptr }))
}

/// `PyErr_Occurred()` after a callback.
pub(super) fn pending_error() -> bool {
    PENDING_ERROR.with(|slot| slot.borrow().is_some())
}

/// Leave `err` set as the "current exception" (first one wins).
pub(super) fn set_pending_error(err: PyError) {
    PENDING_ERROR.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(err);
        }
    });
}

pub(super) fn take_pending_error() -> Option<PyError> {
    PENDING_ERROR.with(|slot| slot.borrow_mut().take())
}

/// `print_or_clear_traceback`: report a callback's exception through
/// `sys.unraisablehook` when tracebacks are enabled, else drop it.
pub(super) fn print_or_clear(interp: &mut Interpreter, err: PyError, callable: &Value) {
    if callback_tracebacks() {
        let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        interp.report_unraisable(err, &frames, None, callable.clone());
    }
    pyrust_core::reset_captured_error_frames();
}

/// `PyErr_Print()` / `PyErr_Clear()` of a pending callback error that is
/// superseded by an SQLite error.
pub(super) fn print_or_clear_pending(interp: &mut Interpreter) {
    let Some(err) = take_pending_error() else {
        return;
    };
    if callback_tracebacks() {
        let line = interp.format_error_line(&err);
        if let Ok(sys) = interp.load_module("sys")
            && let Ok(stderr) = interp.get_attr(&sys, "stderr")
            && !stderr.is_none()
            && let Ok(write) = interp.get_attr(&stderr, "write")
        {
            let _ = call(interp, write, &[Value::string(format!("{line}\n"))]);
        }
    }
    pyrust_core::reset_captured_error_frames();
}

// ── Python ↔ SQLite values ───────────────────────────────────────────────────

/// The value behind an `int` / `float` / `str` / bytes-like subclass instance.
fn backing(value: &Value) -> Option<Value> {
    if matches!(value.kind(), ValueKind::PyInstance(_)) {
        builtin_data_backing(value)
    } else {
        None
    }
}

/// `_pysqlite_long_as_int64`.
pub(super) fn long_as_int64(value: &Value) -> Result<i64> {
    match value.kind() {
        ValueKind::Int(n) => Ok(n),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        _ => Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to SQLite INTEGER".to_string(),
        )),
    }
}

/// A Python value classified the way `bind_param` / `_pysqlite_set_result`
/// classify it (exact types first, then subclasses, then the buffer
/// protocol).
pub(super) enum SqlValue {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
    /// Not representable; carries the type name.
    Unsupported(String),
}

/// Whether `value` exports the buffer protocol (`PyObject_CheckBuffer`).
fn has_buffer(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Bytes(_) => true,
        ValueKind::BuiltinObject { .. } => {
            pyrust_builtins::bytearray::as_bytearray_snapshot(value).is_some()
                || pyrust_builtins::memoryview::is_memoryview(value)
        }
        ValueKind::PyInstance(_) => {
            backing(value).is_some_and(|b| has_buffer(&b))
                || lookup_value_special_method(value, "__buffer__").is_some()
        }
        _ => false,
    }
}

/// The bytes of a buffer-protocol object.
pub(super) fn buffer_bytes(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(bytes) = value.kind() {
        return Ok(bytes.as_ref().clone());
    }
    Ok(PyBytesLike::try_from_value_with_interp(interp, value, "", "")?.into_vec())
}

/// Classify a Python value for SQLite.
pub(super) fn classify(interp: &mut Interpreter, value: &Value) -> Result<SqlValue> {
    Ok(match value.kind() {
        ValueKind::None => SqlValue::Null,
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => {
            SqlValue::Int(long_as_int64(value)?)
        }
        ValueKind::Float(f) => SqlValue::Float(f),
        ValueKind::Str(s) => SqlValue::Text(s.to_owned()),
        ValueKind::Bytes(b) => SqlValue::Blob(b.as_ref().clone()),
        _ => {
            if let Some(inner) = backing(value) {
                match inner.kind() {
                    ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => {
                        return Ok(SqlValue::Int(long_as_int64(&inner)?));
                    }
                    ValueKind::Float(f) => return Ok(SqlValue::Float(f)),
                    ValueKind::Str(s) => return Ok(SqlValue::Text(s.to_owned())),
                    _ => {}
                }
            }
            if has_buffer(value) {
                SqlValue::Blob(buffer_bytes(interp, value)?)
            } else {
                SqlValue::Unsupported(value_type_name_str(value).into_owned())
            }
        }
    })
}

/// Text with lone surrogates cannot be encoded to UTF-8.
pub(super) fn check_encodable(text: &str) -> Result<()> {
    // PyRust strings are WTF-8/CESU-8 internally; a lone surrogate shows up
    // as an `ED A0..BF xx` sequence, which `str::from_utf8` rejects.
    if std::str::from_utf8(text.as_bytes()).is_ok() {
        return Ok(());
    }
    Err(PyError::named(
        "UnicodeEncodeError",
        "'utf-8' codec can't encode character: surrogates not allowed".to_string(),
    ))
}

/// Decode SQLite text (`PyUnicode_FromStringAndSize`, strict UTF-8).
pub(super) fn decode_text(bytes: &[u8]) -> Result<Value> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(Value::string(text)),
        Err(err) => {
            let start = err.valid_up_to();
            let byte = bytes.get(start).copied().unwrap_or(0);
            let reason = if err.error_len().is_none() {
                "unexpected end of data"
            } else if (0x80..0xc2).contains(&byte) || byte >= 0xf5 {
                "invalid start byte"
            } else {
                "invalid continuation byte"
            };
            Err(PyError::named(
                "UnicodeDecodeError",
                format!(
                    "'utf-8' codec can't decode byte 0x{byte:02x} in position {start}: {reason}"
                ),
            ))
        }
    }
}

/// Raw bytes of a column or value buffer.
///
/// # Safety
/// `ptr` must be NULL or point to `len` readable bytes.
pub(super) unsafe fn raw_bytes<'a>(ptr: *const c_void, len: c_int) -> &'a [u8] {
    if ptr.is_null() || len <= 0 {
        return &[];
    }
    // SAFETY: guaranteed by the caller.
    unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len as usize) }
}

/// `_pysqlite_build_py_params`: one UDF argument.
///
/// # Safety
/// `value` must be a valid `sqlite3_value` for the current callback.
pub(super) unsafe fn value_to_py(value: *mut ffi::sqlite3_value) -> Result<Value> {
    // SAFETY: `value` is valid for the duration of the callback.
    unsafe {
        Ok(match ffi::sqlite3_value_type(value) {
            ffi::SQLITE_INTEGER => Value::int(ffi::sqlite3_value_int64(value)),
            ffi::SQLITE_FLOAT => Value::float(ffi::sqlite3_value_double(value)),
            ffi::SQLITE_TEXT => {
                let text = ffi::sqlite3_value_text(value);
                let len = ffi::sqlite3_value_bytes(value);
                decode_text(raw_bytes(text.cast(), len))?
            }
            ffi::SQLITE_BLOB => {
                let blob = ffi::sqlite3_value_blob(value);
                let len = ffi::sqlite3_value_bytes(value);
                Value::bytes(raw_bytes(blob, len).to_vec())
            }
            _ => Value::none(),
        })
    }
}

/// `_pysqlite_set_result`.
///
/// # Safety
/// `ctx` must be the `sqlite3_context` of the running callback.
pub(super) unsafe fn set_result(
    interp: &mut Interpreter,
    ctx: *mut ffi::sqlite3_context,
    value: &Value,
) -> Result<()> {
    let classified = classify(interp, value)?;
    // SAFETY: `ctx` is valid for the duration of the callback; text/blob
    // buffers are copied (`SQLITE_TRANSIENT`).
    unsafe {
        match classified {
            SqlValue::Null => ffi::sqlite3_result_null(ctx),
            SqlValue::Int(n) => ffi::sqlite3_result_int64(ctx, n),
            SqlValue::Float(f) => ffi::sqlite3_result_double(ctx, f),
            SqlValue::Text(text) => {
                check_encodable(&text)?;
                let Ok(len) = c_int::try_from(text.len()) else {
                    return Err(PyError::named(
                        "OverflowError",
                        "string is longer than INT_MAX bytes".to_string(),
                    ));
                };
                ffi::sqlite3_result_text(
                    ctx,
                    text.as_ptr().cast::<c_char>(),
                    len,
                    ffi::SQLITE_TRANSIENT(),
                );
            }
            SqlValue::Blob(bytes) => {
                let Ok(len) = c_int::try_from(bytes.len()) else {
                    return Err(PyError::named(
                        "OverflowError",
                        "BLOB longer than INT_MAX bytes".to_string(),
                    ));
                };
                ffi::sqlite3_result_blob(
                    ctx,
                    bytes.as_ptr().cast::<c_void>(),
                    len,
                    ffi::SQLITE_TRANSIENT(),
                );
            }
            SqlValue::Unsupported(type_name) => {
                return Err(sqlite_exc(
                    Exc::ProgrammingError,
                    format!("User-defined functions cannot return '{type_name}' values to SQLite"),
                ));
            }
        }
    }
    Ok(())
}
