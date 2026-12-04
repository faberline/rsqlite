//! The database connection: the public way to run SQL.

use std::path::Path;

use crate::error::{Error, Result};
use crate::exec::{
    journal_mode_is_wal, number_to_text, read_journal_mode, run_alter_table, run_compound,
    run_create_index, run_create_table, run_create_view, run_delete, run_drop_index,
    run_drop_table, run_drop_view, run_insert, run_select, run_update, run_vacuum,
    set_journal_mode, wal_checkpoint, QueryResult,
};
use crate::sql::{parse_statement_temp, Statement};
use crate::storage::{Pager, Storage};
use crate::value::Value;

/// An open database.
///
/// ```no_run
/// let mut db = rsqlite::Database::open("app.db")?;
/// let result = db.query("SELECT name, age FROM users WHERE age >= 18 ORDER BY name")?;
/// for row in &result.rows {
///     println!("{row:?}");
/// }
/// # Ok::<(), rsqlite::Error>(())
/// ```
pub struct Database {
    pager: Pager,
    /// `BEGIN` started a transaction that has no `COMMIT` or `ROLLBACK` yet.
    explicit: bool,
}

impl Database {
    /// Open the database file at `path`. A file that does not exist is an
    /// empty database.
    pub fn open(path: impl AsRef<Path>) -> Result<Database> {
        Ok(Database {
            pager: Pager::open(path)?,
            explicit: false,
        })
    }

    /// Open a database that is in `storage`.
    pub fn from_storage(storage: Box<dyn Storage>) -> Result<Database> {
        Ok(Database {
            pager: Pager::from_storage(storage)?,
            explicit: false,
        })
    }

    /// The number of page reads so far. A test uses the difference of two values to measure a query.
    pub fn pages_read(&self) -> u64 {
        self.pager.pages_read()
    }

    /// Run the statements in `sql` and give the rows of the last `SELECT`.
    ///
    /// The result has no columns and no rows when `sql` has no `SELECT`.
    /// `CREATE TABLE`, `CREATE INDEX`, `DROP INDEX`, `INSERT`, `DELETE`,
    /// `UPDATE` and `VACUUM` change the database. `PRAGMA journal_mode`
    /// reads the mode, or switches it to `wal` or `delete`.
    /// When such a statement gives an error, it changes nothing, and the
    /// statements before it stay. A statement that names the temp database
    /// gives "unsupported" until the temp database is done (#171).
    ///
    /// Without `BEGIN`, each statement is one transaction. After `BEGIN`,
    /// the changes are in the database file only after `COMMIT`, and
    /// `ROLLBACK` drops them. A transaction that is open when the
    /// `Database` is dropped is dropped too.
    pub fn query(&mut self, sql: &str) -> Result<QueryResult> {
        let mut last = QueryResult {
            columns: Vec::new(),
            rows: Vec::new(),
        };
        self.execute(sql, &mut |result| last = result)?;
        Ok(last)
    }

    /// Run the statements in `sql` and give the rows of each `SELECT` to
    /// `each`. The rules of [`Database::query`] apply.
    pub fn execute(&mut self, sql: &str, each: &mut dyn FnMut(QueryResult)) -> Result<()> {
        self.run(sql, &[], each)
    }

    /// Run the statements in `sql` with the values `params` for the bound
    /// parameters, and give the rows of the last `SELECT`. The numbers of
    /// the parameters start at 1 in each statement: `?1` is `params[0]`.
    /// A parameter with no value is NULL. The rules of [`Database::query`]
    /// apply.
    ///
    /// ```no_run
    /// let mut db = rsqlite::Database::open("app.db")?;
    /// let result = db.query_with(
    ///     "SELECT name FROM users WHERE age >= ? AND name LIKE :pattern",
    ///     &[rsqlite::Value::Integer(18), rsqlite::Value::Text("A%".into())],
    /// )?;
    /// # Ok::<(), rsqlite::Error>(())
    /// ```
    pub fn query_with(&mut self, sql: &str, params: &[Value]) -> Result<QueryResult> {
        let mut last = QueryResult {
            columns: Vec::new(),
            rows: Vec::new(),
        };
        self.run(sql, params, &mut |result| last = result)?;
        Ok(last)
    }

    /// Run the statements in `sql` with the values `params`, as
    /// [`Database::query_with`] does, and drop the rows.
    pub fn execute_with(&mut self, sql: &str, params: &[Value]) -> Result<()> {
        self.run(sql, params, &mut |_| {})
    }

    /// The statements of `sql` one after another. `params` are the values
    /// of the bound parameters of each statement.
    fn run(
        &mut self,
        sql: &str,
        params: &[Value],
        each: &mut dyn FnMut(QueryResult),
    ) -> Result<()> {
        self.pager.refresh()?;
        let mut from = 0;
        while let Some((statement, next, temp)) = parse_statement_temp(sql, from, params)? {
            from = next;
            if temp {
                return Err(Error::Unsupported("the temp database".into()));
            }
            match statement {
                Statement::Select(select) => each(run_select(&mut self.pager, &select)?),
                Statement::Compound(compound) => each(run_compound(&mut self.pager, &compound)?),
                Statement::CreateTable(create) => {
                    self.change(|pager| run_create_table(pager, &create))?
                }
                Statement::CreateIndex(create) => {
                    self.change(|pager| run_create_index(pager, &create))?
                }
                Statement::DropIndex(drop) => self.change(|pager| run_drop_index(pager, &drop))?,
                Statement::DropTable(drop) => self.change(|pager| run_drop_table(pager, &drop))?,
                Statement::CreateView(create) => {
                    self.change(|pager| run_create_view(pager, &create))?
                }
                Statement::DropView(drop) => self.change(|pager| run_drop_view(pager, &drop))?,
                Statement::AlterTable(alter) => {
                    self.change(|pager| run_alter_table(pager, &alter))?
                }
                Statement::Insert(insert) => self.change(|pager| run_insert(pager, &insert))?,
                Statement::Delete(delete) => self.change(|pager| run_delete(pager, &delete))?,
                Statement::Update(update) => self.change(|pager| run_update(pager, &update))?,
                Statement::Pragma { name, value } => each(self.pragma(&name, value.as_deref())?),
                Statement::Vacuum => {
                    if self.explicit {
                        return Err(Error::Sql("cannot VACUUM from within a transaction".into()));
                    }
                    self.change(run_vacuum)?
                }
                Statement::Begin => self.transaction(false, "cannot start a transaction within")?,
                Statement::Commit => {
                    self.transaction(true, "cannot commit - no")?;
                    self.pager.commit()?
                }
                Statement::Rollback => {
                    self.transaction(true, "cannot rollback - no")?;
                    self.pager.rollback()
                }
            };
        }
        Ok(())
    }

    /// `PRAGMA journal_mode`, read or set to `wal` or `delete`, and
    /// `PRAGMA wal_checkpoint`. The other pragmas and the other modes are unsupported.
    fn pragma(&mut self, name: &str, value: Option<&str>) -> Result<QueryResult> {
        if name.eq_ignore_ascii_case("wal_checkpoint") {
            return self.wal_checkpoint(value);
        }
        if !name.eq_ignore_ascii_case("journal_mode") {
            return Err(Error::Unsupported(format!("PRAGMA {name}")));
        }
        let Some(value) = value else {
            return Ok(read_journal_mode(&self.pager));
        };
        let value = value.to_ascii_lowercase();
        let wal = match value.as_str() {
            "wal" => true,
            "delete" => false,
            "truncate" | "persist" | "memory" | "off" => {
                return Err(Error::Unsupported(format!("PRAGMA journal_mode = {value}")))
            }
            _ => return Ok(read_journal_mode(&self.pager)),
        };
        if journal_mode_is_wal(&self.pager) == wal {
            return Ok(read_journal_mode(&self.pager));
        }
        if self.explicit || self.pager.in_transaction() {
            let message = if wal {
                "cannot change into wal mode from within a transaction"
            } else {
                "cannot change out of wal mode from within a transaction"
            };
            return Err(Error::Sql(message.into()));
        }
        set_journal_mode(&mut self.pager, wal)?;
        Ok(read_journal_mode(&self.pager))
    }

    /// `PRAGMA wal_checkpoint`, with an optional mode. Every mode runs the same
    /// full checkpoint.
    fn wal_checkpoint(&mut self, value: Option<&str>) -> Result<QueryResult> {
        let mut truncate = false;
        if let Some(value) = value {
            let mode = value.to_ascii_lowercase();
            if !matches!(mode.as_str(), "passive" | "full" | "restart" | "truncate") {
                return Err(Error::Unsupported(format!(
                    "PRAGMA wal_checkpoint = {value}"
                )));
            }
            truncate = mode == "truncate";
        }
        wal_checkpoint(&mut self.pager, truncate)
    }

    /// `BEGIN` needs `explicit` = `false`, and `COMMIT` and `ROLLBACK` need
    /// `true`. Then `explicit` gets the other value. `BEGIN` takes no lock:
    /// the first change of the transaction takes the write lock.
    fn transaction(&mut self, want: bool, problem: &str) -> Result<()> {
        if self.explicit != want {
            let state = if want {
                "transaction is active"
            } else {
                "a transaction"
            };
            return Err(Error::Sql(format!("{problem} {state}")));
        }
        self.explicit = !want;
        Ok(())
    }

    /// Run one statement that changes the database. Without `BEGIN`, the
    /// statement is one transaction.
    fn change(&mut self, run: impl FnOnce(&mut Pager) -> Result<()>) -> Result<()> {
        self.pager.begin_statement()?;
        let result = run(&mut self.pager);
        self.pager.end_statement(result.is_ok());
        if self.explicit {
            return result;
        }
        match result {
            Ok(()) => self.pager.commit(),
            Err(error) => {
                self.pager.rollback();
                Err(error)
            }
        }
    }
}

/// The text of a value as the `sqlite3` program shows it in its list mode:
/// NULL is empty and a blob is its bytes as text.
pub fn display_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Text(text) => text.clone(),
        Value::Blob(blob) => String::from_utf8_lossy(blob).into_owned(),
        number => number_to_text(number).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::MemStorage;

    #[test]
    fn storage_that_is_not_a_database_does_not_open() {
        let storage = MemStorage::new(vec![7; 4096]);
        assert!(Database::from_storage(Box::new(storage)).is_err());
        // A file that does not exist is an empty database.
        let mut absent = Database::open("/nonexistent/rsqlite/no.db").unwrap();
        let rows = absent.query("SELECT name FROM sqlite_schema").unwrap().rows;
        assert!(rows.is_empty());
    }

    #[test]
    fn each_class_has_its_text() {
        assert_eq!(display_value(&Value::Null), "");
        assert_eq!(display_value(&Value::Integer(-3)), "-3");
        assert_eq!(display_value(&Value::Real(2.0)), "2.0");
        assert_eq!(display_value(&Value::Text("a b".into())), "a b");
        assert_eq!(display_value(&Value::Blob(b"hi".to_vec())), "hi");
    }

    fn memory() -> Database {
        Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap()
    }

    #[test]
    fn a_statement_that_names_temp_is_unsupported_and_changes_nothing() {
        let mut db = memory();
        db.query("CREATE TABLE t(a); INSERT INTO t VALUES (1)")
            .unwrap();
        for sql in [
            "CREATE TEMP TABLE n(a)",
            "CREATE TEMPORARY TABLE n(a)",
            "CREATE TABLE temp.n(a)",
            "SELECT * FROM temp.t",
            "INSERT INTO temp.t VALUES (2)",
            "DELETE FROM temp.t",
            "UPDATE temp.t SET a = 2",
            "DROP TABLE temp.t",
            "SELECT * FROM t WHERE a IN (SELECT 1) OR EXISTS (SELECT 1 FROM temp.t)",
        ] {
            let error = db.query(sql).unwrap_err();
            assert!(
                matches!(&error, Error::Unsupported(m) if m == "the temp database"),
                "{sql}: {error:?}"
            );
        }
        let rows = db.query("SELECT a FROM t").unwrap().rows;
        assert_eq!(rows, vec![vec![Value::Integer(1)]]);
        let names = db.query("SELECT name FROM sqlite_schema").unwrap().rows;
        assert_eq!(names, vec![vec![Value::Text("t".into())]]);
    }

    #[test]
    fn the_schema_name_main_still_works() {
        let mut db = memory();
        db.query("CREATE TABLE t(a); INSERT INTO main.t VALUES (5)")
            .unwrap();
        let rows = db.query("SELECT a FROM main.t").unwrap().rows;
        assert_eq!(rows, vec![vec![Value::Integer(5)]]);
        db.query("ALTER TABLE main.t RENAME TO u").unwrap();
        db.query("DROP TABLE main.u").unwrap();
    }

    #[test]
    fn a_parse_error_comes_before_the_temp_error() {
        let mut db = memory();
        let error = db.query("CREATE TEMP TABLE main.t(a)").unwrap_err();
        assert_eq!(
            error.to_string(),
            "temporary table name must be unqualified"
        );
    }
}
