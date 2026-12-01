//! CPython 3.12.3's docstrings for the `sqlite3` callables
//! (`Modules/_sqlite/clinic/*.c.h`), read back by `__doc__`.

/// The docstring of a native `sqlite3` callable, by registry name
/// (`Some(None)`: registered, without a docstring).
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("sqlite3.")?;
    Some(match name {
        "adapt" => Some("Adapt given object to given protocol."),
        "complete_statement" => Some("Checks if a string contains a complete SQL statement."),
        "connect" => Some(
            "Opens a connection to the SQLite database file database.\n\
             \n\
             You can use \":memory:\" to open a database connection to a database that resides\n\
             in RAM instead of on disk.",
        ),
        "enable_callback_tracebacks" => {
            Some("Enable or disable callback functions throwing errors to stderr.")
        }
        "register_adapter" => Some("Register a function to adapt Python objects to SQLite values."),
        "register_converter" => {
            Some("Register a function to convert SQLite values to Python objects.")
        }
        "DateFromTicks" | "TimeFromTicks" | "TimestampFromTicks" | "__getattr__" => None,
        "Connection.backup" => Some("Makes a backup of the database."),
        "Connection.close" => Some(
            "Close the database connection.\n\
             \n\
             Any pending transaction is not committed implicitly.",
        ),
        "Connection.commit" => Some(
            "Commit any pending transaction to the database.\n\
             \n\
             If there is no open transaction, this method is a no-op.",
        ),
        "Connection.create_aggregate" => Some("Creates a new aggregate."),
        "Connection.create_collation" => Some("Creates a collation function."),
        "Connection.create_function" => Some("Creates a new function."),
        "Connection.cursor" => Some("Return a cursor for the connection."),
        "Connection.enable_load_extension" => {
            Some("Enable dynamic loading of SQLite extension modules.")
        }
        "Connection.__enter__" => Some(
            "Called when the connection is used as a context manager.\n\
             \n\
             Returns itself as a convenience to the caller.",
        ),
        "Connection.executemany" | "Cursor.executemany" => {
            Some("Repeatedly executes an SQL statement.")
        }
        "Connection.executescript" | "Cursor.executescript" => {
            Some("Executes multiple SQL statements at once.")
        }
        "Connection.execute" | "Cursor.execute" => Some("Executes an SQL statement."),
        "Connection.__exit__" => Some(
            "Called when the connection is used as a context manager.\n\
             \n\
             If there was any exception, a rollback takes place; otherwise we commit.",
        ),
        "Connection.interrupt" => Some("Abort any pending database operation."),
        "Connection.iterdump" => {
            Some("Returns iterator to the dump of the database in an SQL text format.")
        }
        "Connection.load_extension" => Some("Load SQLite extension module."),
        "Connection.rollback" => Some(
            "Roll back to the start of any pending transaction.\n\
             \n\
             If there is no open transaction, this method is a no-op.",
        ),
        "Connection.set_authorizer" => Some("Sets authorizer callback."),
        "Connection.set_progress_handler" => Some("Sets progress handler callback."),
        "Connection.set_trace_callback" => {
            Some("Sets a trace callback called for each SQL statement (passed as unicode).")
        }
        "Connection.setlimit" => Some(
            "Set connection run-time limits.\n\
             \n\
             \x20 category\n\
             \x20   The limit category to be set.\n\
             \x20 limit\n\
             \x20   The new limit. If the new limit is a negative number, the limit is\n\
             \x20   unchanged.\n\
             \n\
             Attempts to increase a limit above its hard upper bound are silently truncated\n\
             to the hard upper bound. Regardless of whether or not the limit was changed,\n\
             the prior value of the limit is returned.",
        ),
        "Connection.getlimit" => Some(
            "Get connection run-time limits.\n\
             \n\
             \x20 category\n\
             \x20   The limit category to be queried.",
        ),
        "Connection.serialize" => Some(
            "Serialize a database into a byte string.\n\
             \n\
             \x20 name\n\
             \x20   Which database to serialize.\n\
             \n\
             For an ordinary on-disk database file, the serialization is just a copy of the\n\
             disk file. For an in-memory database or a \"temp\" database, the serialization is\n\
             the same sequence of bytes which would be written to disk if that database\n\
             were backed up to disk.",
        ),
        "Connection.deserialize" => Some(
            "Load a serialized database.\n\
             \n\
             \x20 data\n\
             \x20   The serialized database content.\n\
             \x20 name\n\
             \x20   Which database to reopen with the deserialization.\n\
             \n\
             The deserialize interface causes the database connection to disconnect from the\n\
             target database, and then reopen it as an in-memory database based on the given\n\
             serialized data.\n\
             \n\
             The deserialize interface will fail with SQLITE_BUSY if the database is\n\
             currently in a read transaction or is involved in a backup operation.",
        ),
        "Connection.create_window_function" => Some(
            "Creates or redefines an aggregate window function. Non-standard.\n\
             \n\
             \x20 name\n\
             \x20   The name of the SQL aggregate window function to be created or\n\
             \x20   redefined.\n\
             \x20 num_params\n\
             \x20   The number of arguments the step and inverse methods takes.\n\
             \x20 aggregate_class\n\
             \x20   A class with step(), finalize(), value(), and inverse() methods.\n\
             \x20   Set to None to clear the window function.",
        ),
        "Connection.blobopen" => Some(
            "Open and return a BLOB object.\n\
             \n\
             \x20 table\n\
             \x20   Table name.\n\
             \x20 column\n\
             \x20   Column name.\n\
             \x20 row\n\
             \x20   Row index.\n\
             \x20 readonly\n\
             \x20   Open the BLOB without write permissions.\n\
             \x20 name\n\
             \x20   Database name.",
        ),
        "Connection.setconfig" => Some(
            "Set a boolean connection configuration option.\n\
             \n\
             \x20 op\n\
             \x20   The configuration verb; one of the sqlite3.SQLITE_DBCONFIG codes.",
        ),
        "Connection.getconfig" => Some(
            "Query a boolean connection configuration option.\n\
             \n\
             \x20 op\n\
             \x20   The configuration verb; one of the sqlite3.SQLITE_DBCONFIG codes.",
        ),
        "Cursor.close" => Some("Closes the cursor."),
        "Cursor.fetchall" => Some("Fetches all rows from the resultset."),
        "Cursor.fetchmany" => Some(
            "Fetches several rows from the resultset.\n\
             \n\
             \x20 size\n\
             \x20   The default value is set by the Cursor.arraysize attribute.",
        ),
        "Cursor.fetchone" => Some("Fetches one row from the resultset."),
        "Cursor.setinputsizes" | "Cursor.setoutputsize" => {
            Some("Required by DB-API. Does nothing in sqlite3.")
        }
        "Row.keys" => Some("Returns the keys of the row."),
        "Blob.close" => Some("Close the blob."),
        "Blob.__enter__" => Some("Blob context manager enter."),
        "Blob.__exit__" => Some("Blob context manager exit."),
        "Blob.read" => Some(
            "Read data at the current offset position.\n\
             \n\
             \x20 length\n\
             \x20   Read length in bytes.\n\
             \n\
             If the end of the blob is reached, the data up to end of file will be returned.\n\
             When length is not specified, or is negative, Blob.read() will read until the\n\
             end of the blob.",
        ),
        "Blob.seek" => Some(
            "Set the current access position to offset.\n\
             \n\
             The origin argument defaults to os.SEEK_SET (absolute blob positioning).\n\
             Other values for origin are os.SEEK_CUR (seek relative to the current position)\n\
             and os.SEEK_END (seek relative to the blob's end).",
        ),
        "Blob.tell" => Some("Return the current access position for the blob."),
        "Blob.write" => Some(
            "Write data at the current offset.\n\
             \n\
             This function cannot change the blob length.  Writing beyond the end of the\n\
             blob will result in an exception being raised.",
        ),
        _ => return None,
    })
}
