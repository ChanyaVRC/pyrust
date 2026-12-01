// `sqlite3.dump` submodule — 100% native Rust implementation of CPython
// 3.12.3's `Lib/sqlite3/dump.py` (issues #3251, #3647).
//
// `_iterdump(connection)` returns a lazy generator of SQL statements (the
// generator body lives in `sqlite3/dump.rs`); `Connection.iterdump()`
// delegates here, exactly like CPython's `pysqlite_connection_iterdump`.
//
// Reference: <https://docs.python.org/3/library/sqlite3.html#sqlite3.Connection.iterdump>

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::builtin_args::PyValue;
use crate::value::Value;

pyrust_module! {
    constants {
        "__package__" => Value::string("sqlite3"),
    }

    fn _iterdump(connection: PyValue) -> Result<Value> {
        let _ = _interp;
        Ok(crate::builtin_modules::sqlite3::dump::iterdump(connection.0))
    }
}
