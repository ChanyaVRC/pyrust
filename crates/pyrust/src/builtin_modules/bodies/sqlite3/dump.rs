//! `sqlite3.dump._iterdump` (CPython 3.12.3 `Lib/sqlite3/dump.py`) as a lazy
//! native generator.  Like the Python original it works through the
//! connection's Python-level `cursor()` / `execute()` / `fetchall()`, so
//! connection and cursor subclasses see the same calls.

use std::collections::VecDeque;

use crate::builtin_modules::difflib::support::{GenBody, generator};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

const TABLES_QUERY: &str = "
        SELECT \"name\", \"type\", \"sql\"
        FROM \"sqlite_master\"
            WHERE \"sql\" NOT NULL AND
            \"type\" == 'table'
            ORDER BY \"name\"
        ";

const OTHERS_QUERY: &str = "
        SELECT \"name\", \"type\", \"sql\"
        FROM \"sqlite_master\"
            WHERE \"sql\" NOT NULL AND
            \"type\" IN ('index', 'trigger', 'view')
        ";

enum Phase {
    Start,
    Tables,
    Others,
    Done,
}

struct IterDump {
    connection: Value,
    cursor: Option<Value>,
    phase: Phase,
    tables: VecDeque<Vec<Value>>,
    tables_loaded: bool,
    /// The cursor of the running `INSERT` query, iterated lazily.
    rows: Option<Value>,
    pending: VecDeque<String>,
    sqlite_sequence: Vec<String>,
    writeable_schema: bool,
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let method = interp.get_attr(target, name)?;
    super::engine::call(interp, method, args)
}

fn text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    interp.render_value_as_str(value)
}

/// `str.replace(old, new)` on a value that must be `str`.
fn str_value(value: &Value) -> Result<&str> {
    value.as_str().ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "must be str, not {}",
                crate::interpreter::value_type_name_str(value)
            ),
        )
    })
}

impl IterDump {
    fn cursor(&self) -> Value {
        self.cursor.clone().unwrap_or_else(Value::none)
    }

    fn execute(&self, interp: &mut Interpreter, sql: &str) -> Result<Value> {
        call_method(interp, &self.cursor(), "execute", &[Value::string(sql)])
    }

    fn fetch_rows(&self, interp: &mut Interpreter, sql: &str) -> Result<Vec<Vec<Value>>> {
        let result = self.execute(interp, sql)?;
        let rows = call_method(interp, &result, "fetchall", &[])?;
        let rows = interp.collect_iterable(&rows)?;
        rows.iter()
            .map(|row| interp.collect_iterable(row))
            .collect()
    }

    /// One table of the schema loop; queues its lines.
    fn table(&mut self, interp: &mut Interpreter, row: Vec<Value>) -> Result<()> {
        if row.len() != 3 {
            return Err(PyError::named(
                "ValueError",
                format!(
                    "{} values to unpack (expected 3{})",
                    if row.len() < 3 {
                        "not enough"
                    } else {
                        "too many"
                    },
                    if row.len() < 3 {
                        format!(", got {}", row.len())
                    } else {
                        String::new()
                    }
                ),
            ));
        }
        let table_name = str_value(&row[0])?.to_owned();
        let sql = &row[2];
        if table_name == "sqlite_sequence" {
            let rows = self.fetch_rows(interp, "SELECT * FROM \"sqlite_sequence\";")?;
            let mut lines = vec!["DELETE FROM \"sqlite_sequence\"".to_string()];
            for seq_row in rows {
                let name = text(interp, seq_row.first().unwrap_or(&Value::none()))?;
                let value = text(interp, seq_row.get(1).unwrap_or(&Value::none()))?;
                lines.push(format!(
                    "INSERT INTO \"sqlite_sequence\" VALUES('{name}',{value})"
                ));
            }
            self.sqlite_sequence = lines;
            return Ok(());
        } else if table_name == "sqlite_stat1" {
            self.pending
                .push_back("ANALYZE \"sqlite_master\";".to_string());
        } else if table_name.starts_with("sqlite_") {
            return Ok(());
        } else if str_value(sql)?.starts_with("CREATE VIRTUAL TABLE") {
            if !self.writeable_schema {
                self.writeable_schema = true;
                self.pending
                    .push_back("PRAGMA writable_schema=ON;".to_string());
            }
            self.pending.push_back(format!(
                "INSERT INTO sqlite_master(type,name,tbl_name,rootpage,sql)VALUES('table','{0}','{0}',0,'{1}');",
                table_name.replace('\'', "''"),
                str_value(sql)?.replace('\'', "''"),
            ));
        } else {
            let sql = text(interp, sql)?;
            self.pending.push_back(format!("{sql};"));
        }

        // Build the insert statement for each row of the current table.
        let ident = table_name.replace('"', "\"\"");
        let info = self.fetch_rows(interp, &format!("PRAGMA table_info(\"{ident}\")"))?;
        let mut columns = Vec::with_capacity(info.len());
        for table_info in &info {
            let name = text(interp, table_info.get(1).unwrap_or(&Value::none()))?;
            columns.push(format!("'||quote(\"{}\")||'", name.replace('"', "\"\"")));
        }
        let query = format!(
            "SELECT 'INSERT INTO \"{ident}\" VALUES({})' FROM \"{ident}\";",
            columns.join(",")
        );
        let result = self.execute(interp, &query)?;
        self.rows = Some(crate::interpreter::make_iterator(interp, &result)?);
        Ok(())
    }

    fn others(&mut self, interp: &mut Interpreter) -> Result<()> {
        for row in self.fetch_rows(interp, OTHERS_QUERY)? {
            let sql = text(interp, row.get(2).unwrap_or(&Value::none()))?;
            self.pending.push_back(format!("{sql};"));
        }
        if self.writeable_schema {
            self.pending
                .push_back("PRAGMA writable_schema=OFF;".to_string());
        }
        // gh-79009: statements about `sqlite_sequence` come last.
        for row in std::mem::take(&mut self.sqlite_sequence) {
            self.pending.push_back(format!("{row};"));
        }
        self.pending.push_back("COMMIT;".to_string());
        Ok(())
    }
}

impl GenBody for IterDump {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            if let Some(line) = self.pending.pop_front() {
                return Ok(Some(Value::string(line)));
            }
            match self.phase {
                Phase::Start => {
                    self.cursor = Some(call_method(interp, &self.connection, "cursor", &[])?);
                    // The schema query runs on the next resumption, after
                    // this first `yield`, as in the generator source.
                    self.pending.push_back("BEGIN TRANSACTION;".to_string());
                    self.phase = Phase::Tables;
                }
                Phase::Tables => {
                    if !self.tables_loaded {
                        let rows = self.fetch_rows(interp, TABLES_QUERY)?;
                        self.tables = rows.into();
                        self.tables_loaded = true;
                    }
                    if let Some(rows) = self.rows.clone() {
                        match interp.call_next(&rows, None) {
                            Ok(row) => {
                                let first = interp.eval_index(&row, Value::int(0))?;
                                let line = text(interp, &first)?;
                                return Ok(Some(Value::string(format!("{line};"))));
                            }
                            Err(err) if crate::interpreter::is_stop_iteration_error(&err) => {
                                pyrust_core::reset_captured_error_frames();
                                self.rows = None;
                            }
                            Err(err) => return Err(err),
                        }
                        continue;
                    }
                    match self.tables.pop_front() {
                        Some(row) => self.table(interp, row)?,
                        None => self.phase = Phase::Others,
                    }
                }
                Phase::Others => {
                    self.others(interp)?;
                    self.phase = Phase::Done;
                }
                Phase::Done => return Ok(None),
            }
        }
    }
}

/// `sqlite3.dump._iterdump(connection)`: a generator of SQL statements.
pub(crate) fn iterdump(connection: Value) -> Value {
    generator(IterDump {
        connection,
        cursor: None,
        phase: Phase::Start,
        tables: VecDeque::new(),
        tables_loaded: false,
        rows: None,
        pending: VecDeque::new(),
        sqlite_sequence: Vec::new(),
        writeable_schema: false,
    })
}
