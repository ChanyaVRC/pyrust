// `sqlite3` module — 100% native Rust implementation of CPython 3.12.3's
// `Lib/sqlite3/` package (`__init__.py`, `dbapi2.py`) and the `_sqlite3`
// extension it wraps (`Modules/_sqlite/`), on the bundled SQLite of
// `rusqlite::ffi` (issues #3225, #3647).
//
// - `engine/`: per-GIL module state (`pysqlite_state`), result-code tables,
//   `_pysqlite_seterror`, value conversion and the C-callback bridge.
// - `connection/`: `Connection` and its LRU statement cache.
// - `cursor/`: `_pysqlite_query_execute`, parameter binding / adaptation,
//   column conversion (`detect_types`) and row fetching.
// - `callbacks/`: user-defined functions, aggregates, window functions,
//   collations, and the authorizer / progress / trace hooks.
// - `row/`, `blob/`: `Row` and `Blob`.
// - `adapters/`: `adapt`, `register_adapter`, `register_converter` and the
//   deprecated default date / timestamp adapters and converters.
// - `dump/`: `sqlite3.dump._iterdump`, the generator behind `iterdump()`.
// - `args/`: Argument Clinic wordings for argument errors.
//
// `post_load_init` registers the integer constants, the DB-API type
// constructors and default adapters, and reproduces CPython's namespace
// order (including the `datetime` / `time` / `collections` imports and the
// `dbapi2` submodule binding).
//
// Reference: <https://docs.python.org/3/library/sqlite3.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;
use rusqlite::ffi;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, PyModule, Value, ValueKind};

#[path = "sqlite3/adapters.rs"]
mod adapters;
#[path = "sqlite3/args.rs"]
mod args;
#[path = "sqlite3/blob.rs"]
mod blob;
#[path = "sqlite3/callbacks.rs"]
mod callbacks;
#[path = "sqlite3/connection.rs"]
mod connection;
#[path = "sqlite3/cursor.rs"]
mod cursor;
#[path = "sqlite3/docs.rs"]
mod docs;
#[path = "sqlite3/dump.rs"]
pub(crate) mod dump;
#[path = "sqlite3/engine.rs"]
mod engine;
#[path = "sqlite3/row.rs"]
mod row;

use engine::{ClassRc, EXC_NAMES, ModState};

/// `sqlite3.__doc__` (`Lib/sqlite3/__init__.py`).
const MODULE_DOC: &str = "\n\
The sqlite3 extension module provides a DB-API 2.0 (PEP 249) compliant\n\
interface to the SQLite library, and requires SQLite 3.7.15 or newer.\n\
\n\
To use the module, start by creating a database Connection object:\n\
\n    import sqlite3\n\
    cx = sqlite3.connect(\"test.db\")  # test.db will be created or opened\n\
\n\
The special path name \":memory:\" can be provided to connect to a transient\n\
in-memory database:\n\
\n    cx = sqlite3.connect(\":memory:\")  # connect to a database in RAM\n\
\n\
Once a connection has been established, create a Cursor object and call\n\
its execute() method to perform SQL queries:\n\
\n    cu = cx.cursor()\n\
\n    # create a table\n\
    cu.execute(\"create table lang(name, first_appeared)\")\n\
\n    # insert values into a table\n\
    cu.execute(\"insert into lang values (?, ?)\", (\"C\", 1972))\n\
\n    # execute a query and iterate over the result\n\
    for row in cu.execute(\"select * from lang\"):\n\
        print(row)\n\
\n    cx.close()\n\
\n\
The sqlite3 module is written by Gerhard H\u{e4}ring <gh@ghaering.de>.\n";

/// Names hidden from the module namespace after initialisation.
const HIDDEN: [&str; 5] = [
    "Statement",
    "adapt_date",
    "adapt_datetime",
    "convert_date",
    "convert_timestamp",
];

/// `__doc__` of the `sqlite3` callable `registry_key` (`sqlite3.connect`, ...).
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Native state of the hidden `sqlite3.Statement` objects `Connection.__call__`
/// returns.
pub(crate) struct StatementState {
    /// Keeps the prepared statement alive as long as the object.
    _statement: Rc<connection::Statement>,
}

/// A bare instance of `class` (no `__init__`).
fn new_instance(class: &ClassRc) -> Value {
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs: InstanceAttrs::new(),
    })))
}

/// `raise exc from cause`.
fn chain_cause(interp: &mut Interpreter, exc: PyError, cause: PyError) -> PyError {
    let Ok(exc_value) = interp.materialize_pyerror(exc) else {
        return cause;
    };
    if let Ok(cause_value) = interp.materialize_pyerror(cause) {
        let _ = interp.assign_attr(exc_value.clone(), "__cause__", cause_value.clone());
        let _ = interp.assign_attr(exc_value.clone(), "__context__", cause_value);
        let _ = interp.assign_attr(
            exc_value.clone(),
            "__suppress_context__",
            Value::bool_(true),
        );
    }
    PyError::raised(exc_value)
}

fn receiver<'a>(
    qualname: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(&'a Value, &'a [ExpandedCallArg])> {
    args::receiver(qualname, args)
}

fn no_args<'a>(qualname: &str, args: &'a [ExpandedCallArg]) -> Result<&'a Value> {
    let (this, rest) = receiver(qualname, args)?;
    args::no_args(qualname, rest)?;
    Ok(this)
}

/// Exactly one positional argument after `self` (a slot wrapper).
fn one_arg<'a>(qualname: &str, args: &'a [ExpandedCallArg]) -> Result<(&'a Value, &'a Value)> {
    let (this, rest) = receiver(qualname, args)?;
    if rest.len() != 1 || rest[0].name.is_some() {
        return Err(args::type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    }
    Ok((this, &rest[0].value))
}

/// The `sqlite3_threadsafe()` mode as a DB-API `threadsafety` level.
fn threadsafety() -> i64 {
    // SAFETY: pure query.
    match unsafe { ffi::sqlite3_threadsafe() } {
        0 => 0,
        2 => 1,
        _ => 3,
    }
}

fn sqlite_version() -> String {
    // SAFETY: `sqlite3_libversion` returns a static string.
    engine::cstr_lossy(unsafe { ffi::sqlite3_libversion() }).into_owned()
}

fn module_rc(interp: &mut Interpreter, name: &str) -> Result<Rc<RefCell<PyModule>>> {
    match interp.load_module(name)?.kind() {
        ValueKind::PyModule(module) => Ok(Rc::clone(module)),
        _ => Err(PyError::runtime(format!("{name} is not a module"))),
    }
}

/// `__getattr__` of `sqlite3` / `sqlite3.dbapi2` (PEP 562): the deprecated
/// `version` / `version_info`.
pub(crate) fn deprecated_getattr(
    interp: &mut Interpreter,
    module_name: &str,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let name = match args {
        [arg] if arg.name.is_none() => arg.value.clone(),
        [] => {
            return Err(args::type_error(
                "__getattr__() missing 1 required positional argument: 'name'",
            ));
        }
        _ => {
            return Err(args::type_error(format!(
                "__getattr__() takes 1 positional argument but {} were given",
                args.len()
            )));
        }
    };
    let text = interp.render_value_as_str(&name)?;
    if text == "version" || text == "version_info" {
        let warnings = interp.load_module("warnings")?;
        let warn = interp.get_attr(&warnings, "warn")?;
        let category = crate::interpreter::lookup_exc_class("DeprecationWarning")
            .map(Value::py_class)
            .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".to_string()))?;
        engine::call(
            interp,
            warn,
            &[
                Value::string(format!(
                    "{text} is deprecated and will be removed in Python 3.14"
                )),
                category,
                Value::int(1),
            ],
        )?;
        let module = module_rc(interp, module_name)?;
        let key = format!("_deprecated_{text}");
        let value = module.borrow().attrs.get(key.as_str()).cloned();
        return value.ok_or_else(|| PyError::named("KeyError", format!("'{key}'")));
    }
    let repr = crate::interpreter::render_value_repr(interp, &name)?;
    Err(PyError::named(
        "AttributeError",
        format!("module '{module_name}' has no attribute {repr}"),
    ))
}

// ── Import-time finalisation ─────────────────────────────────────────────────

fn module_class(module: &PyModule, name: &str) -> Result<ClassRc> {
    match module.attrs.get(name).map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("sqlite3: missing class {name}"))),
    }
}

/// Present a natively declared class as the `_sqlite3` C type `tp_name`.
fn adopt_c_type(class: &ClassRc, tp_name: &'static str, doc: Option<&str>) {
    let mut class = class.borrow_mut();
    // C types carry no per-instance `__dict__`.
    class.slots = Some(indexmap::IndexSet::new());
    class.error_name = Some(tp_name);
    class.attrs.insert(
        "__doc__".to_string(),
        doc.map_or_else(Value::none, Value::string),
    );
    class.bump_mutation_version();
}

/// Move `order`'s names (when present) to the end of `attrs`, in order.
fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[String],
) {
    for name in order {
        if let Some(value) = attrs.shift_remove(name.as_str()) {
            attrs.insert(name.clone(), value);
        }
    }
}

/// `vars(sqlite3)` order after the module dunders (CPython 3.12.3).
fn namespace_order() -> Vec<String> {
    let mut order: Vec<String> = [
        "dbapi2",
        "datetime",
        "time",
        "collections",
        "adapt",
        "complete_statement",
        "connect",
        "enable_callback_tracebacks",
        "register_adapter",
        "register_converter",
        "Blob",
        "Connection",
        "Cursor",
        "PrepareProtocol",
        "Row",
        "Error",
        "Warning",
        "InterfaceError",
        "DatabaseError",
        "InternalError",
        "OperationalError",
        "ProgrammingError",
        "IntegrityError",
        "DataError",
        "NotSupportedError",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    order.extend(
        engine::ERROR_CODES
            .iter()
            .map(|(name, _)| (*name).to_string()),
    );
    order.push("PARSE_DECLTYPES".to_string());
    order.push("PARSE_COLNAMES".to_string());
    order.extend(
        engine::OTHER_CONSTANTS
            .iter()
            .map(|(name, _)| (*name).to_string()),
    );
    order.extend(
        [
            "sqlite_version",
            "LEGACY_TRANSACTION_CONTROL",
            "threadsafety",
            "adapters",
            "converters",
            "paramstyle",
            "apilevel",
            "Date",
            "Time",
            "Timestamp",
            "DateFromTicks",
            "TimeFromTicks",
            "TimestampFromTicks",
            "sqlite_version_info",
            "Binary",
            "_deprecated_names",
            "_deprecated_version_info",
            "_deprecated_version",
            "__getattr__",
            "dump",
        ]
        .iter()
        .map(|s| (*s).to_string()),
    );
    order
}

/// Post-import hook: build the module state and finish the namespace the
/// way `Lib/sqlite3/__init__.py` leaves it.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let (classes, exceptions, hidden) = {
        let mut m = module.borrow_mut();
        let classes = [
            module_class(&m, "Connection")?,
            module_class(&m, "Cursor")?,
            module_class(&m, "Row")?,
            module_class(&m, "Blob")?,
            module_class(&m, "PrepareProtocol")?,
            module_class(&m, "Statement")?,
        ];
        let exceptions = EXC_NAMES
            .iter()
            .map(|name| module_class(&m, name))
            .collect::<Result<Vec<_>>>()?;
        let mut hidden = Vec::new();
        for name in HIDDEN {
            hidden.push(m.attrs.shift_remove(name).unwrap_or_else(Value::none));
        }
        (classes, exceptions, hidden)
    };
    let [
        connection_type,
        cursor_type,
        row_type,
        blob_type,
        prepare_protocol,
        statement_type,
    ] = classes;
    adopt_c_type(
        &connection_type,
        "sqlite3.Connection",
        Some("SQLite database connection object."),
    );
    adopt_c_type(
        &cursor_type,
        "sqlite3.Cursor",
        Some("SQLite database cursor class."),
    );
    adopt_c_type(&row_type, "sqlite3.Row", None);
    adopt_c_type(&blob_type, "sqlite3.Blob", None);
    adopt_c_type(
        &prepare_protocol,
        "sqlite3.PrepareProtocol",
        Some("PEP 246 style object adaption protocol type."),
    );
    adopt_c_type(&statement_type, "sqlite3.Statement", None);
    const EXC_TP_NAMES: [&str; 10] = [
        "sqlite3.Warning",
        "sqlite3.Error",
        "sqlite3.InterfaceError",
        "sqlite3.DatabaseError",
        "sqlite3.DataError",
        "sqlite3.OperationalError",
        "sqlite3.IntegrityError",
        "sqlite3.InternalError",
        "sqlite3.ProgrammingError",
        "sqlite3.NotSupportedError",
    ];
    for (class, tp_name) in exceptions.iter().zip(EXC_TP_NAMES) {
        let mut class = class.borrow_mut();
        class.error_name = Some(tp_name);
        class.attrs.insert("__doc__".to_string(), Value::none());
    }

    let builtins = interp.load_module("builtins")?;
    let str_type = interp.get_attr(&builtins, "str")?;
    let bytes_type = interp.get_attr(&builtins, "bytes")?;
    let bytearray_type = interp.get_attr(&builtins, "bytearray")?;
    let memoryview_type = interp.get_attr(&builtins, "memoryview")?;
    let frozenset_type = interp.get_attr(&builtins, "frozenset")?;
    let adapters_dict = Value::dict(crate::value::PyDict::default());
    let converters_dict = Value::dict(crate::value::PyDict::default());
    engine::install_state(ModState {
        exceptions,
        connection_type: Rc::clone(&connection_type),
        cursor_type,
        row_type: Rc::clone(&row_type),
        blob_type,
        prepare_protocol: Rc::clone(&prepare_protocol),
        statement_type,
        adapters: adapters_dict.clone(),
        converters: converters_dict.clone(),
        str_type,
        bytes_type,
        bytearray_type,
    });

    // `register_adapters_and_converters()`.
    let datetime_mod = interp.load_module("datetime")?;
    let date_cls = interp.get_attr(&datetime_mod, "date")?;
    let time_cls = interp.get_attr(&datetime_mod, "time")?;
    let datetime_cls = interp.get_attr(&datetime_mod, "datetime")?;
    let proto = Value::py_class(Rc::clone(&prepare_protocol));
    let [
        _,
        adapt_date,
        adapt_datetime,
        convert_date,
        convert_timestamp,
    ] = hidden
        .try_into()
        .map_err(|_| PyError::runtime("sqlite3: hidden names".to_string()))?;
    interp.dict_set_value(
        &adapters_dict,
        Value::tuple(vec![date_cls.clone(), proto.clone()]),
        adapt_date,
    )?;
    interp.dict_set_value(
        &adapters_dict,
        Value::tuple(vec![datetime_cls.clone(), proto]),
        adapt_datetime,
    )?;
    interp.dict_set_value(&converters_dict, Value::string("DATE"), convert_date)?;
    interp.dict_set_value(
        &converters_dict,
        Value::string("TIMESTAMP"),
        convert_timestamp,
    )?;

    // `collections.abc.Sequence.register(Row)`.
    let abc = interp.load_module("collections.abc")?;
    let sequence = interp.get_attr(&abc, "Sequence")?;
    let register = interp.get_attr(&sequence, "register")?;
    engine::call(interp, register, &[Value::py_class(Rc::clone(&row_type))])?;

    let collections_mod = interp.load_module("collections")?;
    let time_mod = interp.load_module("time")?;
    let version = sqlite_version();
    let version_info: Vec<Value> = version
        .split('.')
        .map(|part| Value::int(part.parse::<i64>().unwrap_or(0)))
        .collect();
    let deprecated_names = engine::call(
        interp,
        frozenset_type,
        &[Value::list(vec![
            Value::string("version"),
            Value::string("version_info"),
        ])],
    )?;

    {
        let mut m = module.borrow_mut();
        let mut set = |name: &str, value: Value| {
            m.attrs.insert(name.to_string(), value);
        };
        set("datetime", datetime_mod);
        set("time", time_mod);
        set("collections", collections_mod);
        for &(name, value) in engine::ERROR_CODES {
            set(name, Value::int(i64::from(value)));
        }
        set(
            "PARSE_DECLTYPES",
            Value::int(i64::from(cursor::PARSE_DECLTYPES)),
        );
        set(
            "PARSE_COLNAMES",
            Value::int(i64::from(cursor::PARSE_COLNAMES)),
        );
        for &(name, value) in engine::OTHER_CONSTANTS {
            set(name, Value::int(i64::from(value)));
        }
        set("sqlite_version", Value::string(&version));
        set(
            "LEGACY_TRANSACTION_CONTROL",
            Value::int(connection::LEGACY_TRANSACTION_CONTROL),
        );
        set("threadsafety", Value::int(threadsafety()));
        set("adapters", adapters_dict);
        set("converters", converters_dict);
        set("paramstyle", Value::string("qmark"));
        set("apilevel", Value::string("2.0"));
        set("Date", date_cls);
        set("Time", time_cls);
        set("Timestamp", datetime_cls);
        set("sqlite_version_info", Value::tuple(version_info));
        set("Binary", memoryview_type);
        set("_deprecated_names", deprecated_names);
        set(
            "_deprecated_version_info",
            Value::tuple(vec![Value::int(2), Value::int(6), Value::int(0)]),
        );
        set("_deprecated_version", Value::string("2.6.0"));
    }

    // `from sqlite3.dbapi2 import *` binds the submodule on the package.
    interp.load_module("sqlite3.dbapi2")?;
    let mut m = module.borrow_mut();
    reorder(&mut m.attrs, &namespace_order());
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__package__" => Value::string("sqlite3"),
    }

    exception Warning;
    exception Error;
    exception InterfaceError(Error);
    exception DatabaseError(Error);
    exception DataError(DatabaseError);
    exception OperationalError(DatabaseError);
    exception IntegrityError(DatabaseError);
    exception InternalError(DatabaseError);
    exception ProgrammingError(DatabaseError);
    exception NotSupportedError(DatabaseError);

    fn adapt(args) -> Result<Value> {
        adapters::adapt_fn(_interp, args)
    }

    fn complete_statement(args) -> Result<Value> {
        const SIG: args::Clinic = args::Clinic {
            fname: "complete_statement",
            params: &["statement"],
            posonly: 0,
            required: 1,
            maxpos: 1,
        };
        let mut b = SIG.bind(args)?;
        let statement = args::c_str("complete_statement", "'statement'", &b.req(0))?;
        let c_sql = std::ffi::CString::new(statement)
            .map_err(|_| args::value_error("embedded null character"))?;
        // SAFETY: `c_sql` is NUL-terminated.
        let complete = unsafe { ffi::sqlite3_complete(c_sql.as_ptr()) };
        Ok(Value::bool_(complete != 0))
    }

    fn connect(args) -> Result<Value> {
        // `module_connect`: every argument goes to `factory`, which defaults
        // to `Connection` (position 5, or keyword `factory`).
        let positional = args.iter().filter(|a| a.name.is_none()).count();
        let factory = if positional > 5 {
            Some(args[5].value.clone())
        } else {
            args.iter()
                .find(|a| a.name.as_deref() == Some("factory"))
                .map(|a| a.value.clone())
        };
        let factory = match factory {
            Some(factory) => factory,
            None => Value::py_class(engine::state()?.connection_type),
        };
        _interp.call_function_expanded(factory, args)
    }

    fn enable_callback_tracebacks(args) -> Result<Value> {
        adapters::enable_callback_tracebacks(_interp, args)?;
        Ok(Value::none())
    }

    fn register_adapter(args) -> Result<Value> {
        adapters::register_adapter(_interp, args)?;
        Ok(Value::none())
    }

    fn register_converter(args) -> Result<Value> {
        adapters::register_converter(_interp, args)?;
        Ok(Value::none())
    }

    fn DateFromTicks(ticks: crate::interpreter::builtin_args::PyValue) -> Result<Value> {
        from_ticks(_interp, ticks.0, "date", 0..3)
    }

    fn TimeFromTicks(ticks: crate::interpreter::builtin_args::PyValue) -> Result<Value> {
        from_ticks(_interp, ticks.0, "time", 3..6)
    }

    fn TimestampFromTicks(ticks: crate::interpreter::builtin_args::PyValue) -> Result<Value> {
        from_ticks(_interp, ticks.0, "datetime", 0..6)
    }

    fn __getattr__(args) -> Result<Value> {
        deprecated_getattr(_interp, MODULE_NAME, args)
    }

    // The default adapters / converters (moved into the registries and out
    // of the namespace by `post_load_init`).
    fn adapt_date(val: crate::interpreter::builtin_args::PyValue) -> Result<Value> {
        adapters::adapt_date(_interp, &val.0)
    }

    fn adapt_datetime(val: crate::interpreter::builtin_args::PyValue) -> Result<Value> {
        adapters::adapt_datetime(_interp, &val.0)
    }

    fn convert_date(val: crate::interpreter::builtin_args::PyValue) -> Result<Value> {
        adapters::convert_date(_interp, &val.0)
    }

    fn convert_timestamp(val: crate::interpreter::builtin_args::PyValue) -> Result<Value> {
        adapters::convert_timestamp(_interp, &val.0)
    }

    class Blob {
        fn __new__(args) -> Result<Value> {
            let _ = (_interp, args);
            Err(blob::cannot_create())
        }

        fn close(args) -> Result<Value> {
            blob::close(no_args("Blob.close", args)?)?;
            Ok(Value::none())
        }

        fn read(args) -> Result<Value> {
            let (this, rest) = receiver("Blob.read", args)?;
            blob::read_method(_interp, this, rest)
        }

        fn write(args) -> Result<Value> {
            let (this, rest) = receiver("Blob.write", args)?;
            blob::write_method(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn tell(args) -> Result<Value> {
            blob::tell(no_args("Blob.tell", args)?)
        }

        fn seek(args) -> Result<Value> {
            let (this, rest) = receiver("Blob.seek", args)?;
            blob::seek(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn __enter__(args) -> Result<Value> {
            blob::enter(no_args("Blob.__enter__", args)?)
        }

        fn __exit__(args) -> Result<Value> {
            let (this, rest) = receiver("Blob.__exit__", args)?;
            blob::exit(this, rest)
        }

        fn __len__(args) -> Result<Value> {
            blob::len(no_args("Blob.__len__", args)?)
        }

        fn __getitem__(args) -> Result<Value> {
            let (this, key) = one_arg("Blob.__getitem__", args)?;
            blob::getitem(_interp, this, key)
        }

        fn __setitem__(args) -> Result<Value> {
            let (this, rest) = receiver("Blob.__setitem__", args)?;
            if rest.len() != 2 {
                return Err(args::type_error(format!(
                    "expected 2 arguments, got {}",
                    rest.len()
                )));
            }
            blob::setitem(_interp, this, &rest[0].value, Some(&rest[1].value))?;
            Ok(Value::none())
        }

        fn __delitem__(args) -> Result<Value> {
            let (this, key) = one_arg("Blob.__delitem__", args)?;
            blob::setitem(_interp, this, key, None)?;
            Ok(Value::none())
        }
    }

    class Connection {
        fn __init__(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.__init__", args)?;
            connection::init(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn __call__(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.__call__", args)?;
            connection::call_statement(_interp, this, rest)
        }

        fn __enter__(args) -> Result<Value> {
            let this = no_args("Connection.__enter__", args)?;
            connection::checked_open(this)?;
            Ok(this.clone())
        }

        fn __exit__(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.__exit__", args)?;
            connection::exit(_interp, this, rest)
        }

        fn cursor(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.cursor", args)?;
            connection::cursor(_interp, this, rest)
        }

        fn execute(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.execute", args)?;
            let cur = connection::new_cursor(_interp, this, None)?;
            cursor::execute_on(_interp, &cur, false, rest)
        }

        fn executemany(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.executemany", args)?;
            let cur = connection::new_cursor(_interp, this, None)?;
            cursor::execute_on(_interp, &cur, true, rest)
        }

        fn executescript(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.executescript", args)?;
            if rest.len() != 1 || rest[0].name.is_some() {
                return Err(args::type_error(format!(
                    "Connection.executescript() takes exactly one argument ({} given)",
                    rest.len()
                )));
            }
            let cur = connection::new_cursor(_interp, this, None)?;
            let method = _interp.get_attr(&cur, "executescript")?;
            _interp.call_function_expanded(method, rest)?;
            Ok(cur)
        }

        fn commit(args) -> Result<Value> {
            connection::commit(_interp, no_args("Connection.commit", args)?)?;
            Ok(Value::none())
        }

        fn rollback(args) -> Result<Value> {
            connection::rollback(_interp, no_args("Connection.rollback", args)?)?;
            Ok(Value::none())
        }

        fn close(args) -> Result<Value> {
            connection::close(_interp, no_args("Connection.close", args)?)?;
            Ok(Value::none())
        }

        fn interrupt(args) -> Result<Value> {
            connection::interrupt(no_args("Connection.interrupt", args)?)?;
            Ok(Value::none())
        }

        fn iterdump(args) -> Result<Value> {
            connection::iterdump(_interp, no_args("Connection.iterdump", args)?)
        }

        fn create_function(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.create_function", args)?;
            connection::create_function(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn create_aggregate(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.create_aggregate", args)?;
            connection::create_aggregate(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn create_window_function(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.create_window_function", args)?;
            connection::create_window_function(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn create_collation(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.create_collation", args)?;
            connection::create_collation(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn set_authorizer(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.set_authorizer", args)?;
            connection::set_authorizer(this, rest)?;
            Ok(Value::none())
        }

        fn set_progress_handler(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.set_progress_handler", args)?;
            connection::set_progress_handler(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn set_trace_callback(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.set_trace_callback", args)?;
            connection::set_trace_callback(this, rest)?;
            Ok(Value::none())
        }

        fn enable_load_extension(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.enable_load_extension", args)?;
            connection::enable_load_extension(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn load_extension(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.load_extension", args)?;
            connection::load_extension(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn backup(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.backup", args)?;
            connection::backup(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn blobopen(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.blobopen", args)?;
            blob::open(_interp, this, rest)
        }

        fn getlimit(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.getlimit", args)?;
            connection::limit(_interp, this, rest, false)
        }

        fn setlimit(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.setlimit", args)?;
            connection::limit(_interp, this, rest, true)
        }

        fn getconfig(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.getconfig", args)?;
            connection::config(_interp, this, rest, false)
        }

        fn setconfig(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.setconfig", args)?;
            connection::config(_interp, this, rest, true)
        }

        fn serialize(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.serialize", args)?;
            connection::serialize(this, rest)
        }

        fn deserialize(args) -> Result<Value> {
            let (this, rest) = receiver("Connection.deserialize", args)?;
            connection::deserialize(_interp, this, rest)?;
            Ok(Value::none())
        }

        #[getter]
        fn isolation_level(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            let (conn, _) = connection::checked_open(self_val.0)?;
            Ok(conn.isolation_level.get().map_or_else(Value::none, Value::string))
        }

        #[setter("isolation_level")]
        fn set_isolation_level(
            #[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            connection::set_isolation_level(_interp, self_val.0, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn autocommit(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            connection::get_autocommit(self_val.0)
        }

        #[setter("autocommit")]
        fn set_autocommit(
            #[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            connection::set_autocommit(_interp, self_val.0, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn in_transaction(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            let (conn, _) = connection::checked_open(self_val.0)?;
            Ok(Value::bool_(conn.in_transaction()))
        }

        #[getter]
        fn total_changes(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            let (_, db) = connection::checked_open(self_val.0)?;
            // SAFETY: `db` is live.
            Ok(Value::int(i64::from(unsafe { ffi::sqlite3_total_changes(db) })))
        }

        #[getter]
        fn row_factory(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            Ok(connection::conn_inner(self_val.0)
                .map_or_else(Value::none, |conn| conn.row_factory.borrow().clone()))
        }

        #[setter("row_factory")]
        fn set_row_factory(
            #[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            let conn = connection::initialized(self_val.0)?;
            *conn.row_factory.borrow_mut() = value.0;
            Ok(Value::none())
        }

        #[getter]
        fn text_factory(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            Ok(connection::conn_inner(self_val.0)
                .map_or_else(Value::none, |conn| conn.text_factory.borrow().clone()))
        }

        #[setter("text_factory")]
        fn set_text_factory(
            #[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            let conn = connection::initialized(self_val.0)?;
            *conn.text_factory.borrow_mut() = value.0;
            Ok(Value::none())
        }

        #[getter("Warning")]
        fn exc_warning(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::Warning)
        }

        #[getter("Error")]
        fn exc_error(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::Error)
        }

        #[getter("InterfaceError")]
        fn exc_interface(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::InterfaceError)
        }

        #[getter("DatabaseError")]
        fn exc_database(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::DatabaseError)
        }

        #[getter("DataError")]
        fn exc_data(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::DataError)
        }

        #[getter("OperationalError")]
        fn exc_operational(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::OperationalError)
        }

        #[getter("IntegrityError")]
        fn exc_integrity(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::IntegrityError)
        }

        #[getter("InternalError")]
        fn exc_internal(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::InternalError)
        }

        #[getter("ProgrammingError")]
        fn exc_programming(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::ProgrammingError)
        }

        #[getter("NotSupportedError")]
        fn exc_not_supported(#[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            exc_value(engine::Exc::NotSupportedError)
        }
    }

    class Cursor {
        fn __init__(args) -> Result<Value> {
            let (this, rest) = receiver("Cursor.__init__", args)?;
            cursor::init(_interp, this, rest)?;
            Ok(Value::none())
        }

        fn __iter__(args) -> Result<Value> {
            Ok(no_args("Cursor.__iter__", args)?.clone())
        }

        fn __next__(args) -> Result<Value> {
            cursor::next(_interp, no_args("Cursor.__next__", args)?)
        }

        fn execute(args) -> Result<Value> {
            let (this, rest) = receiver("Cursor.execute", args)?;
            cursor::execute(_interp, this, rest)
        }

        fn executemany(args) -> Result<Value> {
            let (this, rest) = receiver("Cursor.executemany", args)?;
            cursor::executemany(_interp, this, rest)
        }

        fn executescript(args) -> Result<Value> {
            let (this, rest) = receiver("Cursor.executescript", args)?;
            cursor::executescript(_interp, this, rest)
        }

        fn fetchone(args) -> Result<Value> {
            cursor::fetchone(_interp, no_args("Cursor.fetchone", args)?)
        }

        fn fetchmany(args) -> Result<Value> {
            let (this, rest) = receiver("Cursor.fetchmany", args)?;
            cursor::fetchmany(_interp, this, rest)
        }

        fn fetchall(args) -> Result<Value> {
            cursor::fetchall(_interp, no_args("Cursor.fetchall", args)?)
        }

        fn close(args) -> Result<Value> {
            cursor::close(no_args("Cursor.close", args)?)?;
            Ok(Value::none())
        }

        fn setinputsizes(args) -> Result<Value> {
            let (_, rest) = receiver("Cursor.setinputsizes", args)?;
            const SIG: args::Clinic = args::Clinic {
                fname: "setinputsizes",
                params: &["sizes"],
                posonly: 1,
                required: 1,
                maxpos: 1,
            };
            SIG.bind(rest)?;
            Ok(Value::none())
        }

        fn setoutputsize(args) -> Result<Value> {
            let (_, rest) = receiver("Cursor.setoutputsize", args)?;
            const SIG: args::Clinic = args::Clinic {
                fname: "setoutputsize",
                params: &["size", "column"],
                posonly: 2,
                required: 1,
                maxpos: 2,
            };
            SIG.bind(rest)?;
            Ok(Value::none())
        }

        #[getter]
        fn connection(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            cursor::get_connection(self_val.0)
        }

        #[getter]
        fn description(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            cursor::get_description(self_val.0)
        }

        #[setter("description")]
        fn set_description(
            #[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] _value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }

        #[getter]
        fn lastrowid(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            cursor::get_lastrowid(self_val.0)
        }

        #[setter("lastrowid")]
        fn set_lastrowid(
            #[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] _value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }

        #[getter]
        fn rowcount(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            cursor::get_rowcount(self_val.0)
        }

        #[setter("rowcount")]
        fn set_rowcount(
            #[positional_only] _self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] _value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }

        #[getter]
        fn arraysize(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            cursor::get_arraysize(self_val.0)
        }

        #[setter("arraysize")]
        fn set_arraysize(
            #[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            cursor::set_arraysize(_interp, self_val.0, &value.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn row_factory(#[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>) -> Result<Value> {
            cursor::get_row_factory(self_val.0)
        }

        #[setter("row_factory")]
        fn set_row_factory(
            #[positional_only] self_val: crate::interpreter::builtin_args::PyValueRef<'_>,
            #[positional_only] value: crate::interpreter::builtin_args::PyValue,
        ) -> Result<Value> {
            cursor::set_row_factory_attr(self_val.0, value.0)?;
            Ok(Value::none())
        }
    }

    class PrepareProtocol {
        fn __init__(args) -> Result<Value> {
            let _ = (_interp, args);
            Ok(Value::none())
        }
    }

    class Row {
        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            row::new(args)
        }

        fn keys(args) -> Result<Value> {
            row::keys(no_args("Row.keys", args)?)
        }

        fn __len__(args) -> Result<Value> {
            row::len(no_args("Row.__len__", args)?)
        }

        fn __iter__(args) -> Result<Value> {
            row::iter(_interp, no_args("Row.__iter__", args)?)
        }

        fn __getitem__(args) -> Result<Value> {
            let (this, key) = one_arg("Row.__getitem__", args)?;
            row::getitem(_interp, this, key)
        }

        fn __hash__(args) -> Result<Value> {
            row::hash(_interp, no_args("Row.__hash__", args)?)
        }

        fn __eq__(args) -> Result<Value> {
            let (this, other) = one_arg("Row.__eq__", args)?;
            row::richcompare(_interp, this, other, true)
        }

        fn __ne__(args) -> Result<Value> {
            let (this, other) = one_arg("Row.__ne__", args)?;
            row::richcompare(_interp, this, other, false)
        }

        fn __lt__(args) -> Result<Value> {
            one_arg("Row.__lt__", args)?;
            Ok(Value::not_implemented())
        }

        fn __le__(args) -> Result<Value> {
            one_arg("Row.__le__", args)?;
            Ok(Value::not_implemented())
        }

        fn __gt__(args) -> Result<Value> {
            one_arg("Row.__gt__", args)?;
            Ok(Value::not_implemented())
        }

        fn __ge__(args) -> Result<Value> {
            one_arg("Row.__ge__", args)?;
            Ok(Value::not_implemented())
        }
    }

    // `sqlite3.Statement` (hidden from the namespace by `post_load_init`).
    class Statement {
        fn __new__(args) -> Result<Value> {
            let _ = (_interp, args);
            Err(args::type_error("cannot create 'sqlite3.Statement' instances"))
        }
    }
}

fn readonly_attribute() -> PyError {
    PyError::named("AttributeError", "readonly attribute".to_string())
}

fn exc_value(kind: engine::Exc) -> Result<Value> {
    engine::exc_class(kind).map(Value::py_class)
}

/// `DateFromTicks` / `TimeFromTicks` / `TimestampFromTicks`:
/// `cls(*time.localtime(ticks)[range])`.
fn from_ticks(
    interp: &mut Interpreter,
    ticks: Value,
    class: &str,
    range: std::ops::Range<usize>,
) -> Result<Value> {
    let time_mod = interp.load_module("time")?;
    let localtime = interp.get_attr(&time_mod, "localtime")?;
    let tm = engine::call(interp, localtime, &[ticks])?;
    let fields = interp.collect_iterable(&tm)?;
    let datetime_mod = interp.load_module("datetime")?;
    let cls = interp.get_attr(&datetime_mod, class)?;
    let args: Vec<Value> = fields.get(range).map(<[Value]>::to_vec).unwrap_or_default();
    engine::call(interp, cls, &args)
}
