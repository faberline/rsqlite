//! The database connection: the public way to run SQL.

use std::path::Path;

use crate::error::{Error, Result};
use crate::exec::{
    is_temp_schema_name, journal_mode_is_wal, number_to_text, read_journal_mode, run_alter_table,
    run_compound, run_create_index, run_create_table, run_create_trigger, run_create_view,
    run_delete, run_drop_index, run_drop_table, run_drop_trigger, run_drop_view, run_insert,
    run_select, run_update, run_vacuum, set_journal_mode, wal_checkpoint, QueryResult,
};
use crate::schema::{read_schema, ObjectKind};
use crate::sql::{
    compound_tables, delete_tables, insert_tables, parse_statement_with, select_tables,
    update_tables, SchemaName, Statement, TableName,
};
use crate::storage::{CheckpointMode, MemStorage, OnError, Pager, Storage};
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
    /// The temp database: made at the first temp statement, in memory, never saved.
    temp: Option<Pager>,
    /// `BEGIN` started a transaction that has no `COMMIT` or `ROLLBACK` yet.
    explicit: bool,
}

/// The pager that a statement uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Main,
    Temp,
}

impl Database {
    /// Open the database file at `path`. A file that does not exist is an
    /// empty database.
    pub fn open(path: impl AsRef<Path>) -> Result<Database> {
        Ok(Database {
            pager: Pager::open(path)?,
            temp: None,
            explicit: false,
        })
    }

    /// Open a database that is in `storage`.
    pub fn from_storage(storage: Box<dyn Storage>) -> Result<Database> {
        Ok(Database {
            pager: Pager::from_storage(storage)?,
            temp: None,
            explicit: false,
        })
    }

    /// Run SQL on a pager that the test made, for example with a journal
    /// of its own.
    #[cfg(test)]
    pub(crate) fn with_pager(pager: Pager) -> Database {
        Database {
            pager,
            temp: None,
            explicit: false,
        }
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
    /// statements before it stay.
    ///
    /// Without `BEGIN`, each statement is one transaction. After `BEGIN`,
    /// the changes are in the database file only after `COMMIT`, and
    /// `ROLLBACK` drops them. A transaction that is open when the
    /// `Database` is dropped is dropped too. The temp database follows the
    /// same rules: `ROLLBACK` drops its changes too.
    ///
    /// `CREATE TEMP TABLE` makes a table in the temp database, which is in memory and ends with the `Database`.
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
        let result = self.run_statements(sql, params, each);
        // A transaction of BEGIN keeps its SHARED lock until its end.
        if self.explicit {
            self.pager.end_unused_read();
        } else {
            self.pager.end_read();
        }
        result
    }

    /// The body of [`Database::run`]. The statements read under the SHARED
    /// lock of the database file.
    fn run_statements(
        &mut self,
        sql: &str,
        params: &[Value],
        each: &mut dyn FnMut(QueryResult),
    ) -> Result<()> {
        let mut from = 0;
        while let Some((statement, next)) = parse_statement_with(sql, from, params)? {
            // Each statement is a read of its own, and a transaction is one
            // read from its first look at a page. The end of a transaction
            // reads nothing, so a lock of another program does not stop it.
            if !matches!(statement, Statement::Commit | Statement::Rollback) {
                self.pager.renew_read(self.explicit)?;
            }
            from = next;
            match statement {
                Statement::Select(select) => {
                    let mut tables = Vec::new();
                    select_tables(&select, &mut tables);
                    let target = self.common_target(None, &tables)?;
                    each(run_select(self.pager_of(target)?, &select)?)
                }
                Statement::Compound(compound) => {
                    let mut tables = Vec::new();
                    compound_tables(&compound, &mut tables);
                    let target = self.common_target(None, &tables)?;
                    each(run_compound(self.pager_of(target)?, &compound)?)
                }
                Statement::CreateTable(create) => {
                    let target = if create.schema == SchemaName::Temp {
                        Target::Temp
                    } else {
                        Target::Main
                    };
                    self.change(target, |pager| run_create_table(pager, &create))?
                }
                Statement::CreateIndex(create) => {
                    let target = self.target(create.schema, &create.table)?;
                    self.change(target, |pager| run_create_index(pager, &create))?
                }
                Statement::DropIndex(drop) => {
                    let target = if self.temp_has(&drop.name, ObjectKind::Index)? {
                        Target::Temp
                    } else {
                        Target::Main
                    };
                    self.change(target, |pager| run_drop_index(pager, &drop))?
                }
                Statement::DropTable(drop) => {
                    let target = self.target(drop.schema, &drop.name)?;
                    self.change(target, |pager| run_drop_table(pager, &drop))?
                }
                Statement::CreateView(create) => {
                    let mut tables = Vec::new();
                    select_tables(&create.select, &mut tables);
                    if tables.iter().any(|(schema, _)| *schema == SchemaName::Temp) {
                        return Err(Error::Sql(format!(
                            "view {} cannot reference objects in database temp",
                            create.name
                        )));
                    }
                    self.change(Target::Main, |pager| run_create_view(pager, &create))?
                }
                Statement::DropView(drop) => {
                    if self.temp_has(&drop.name, ObjectKind::Table)? {
                        return Err(Error::Sql(format!(
                            "use DROP TABLE to delete table {}",
                            drop.name
                        )));
                    }
                    self.change(Target::Main, |pager| run_drop_view(pager, &drop))?
                }
                Statement::CreateTrigger(create) => {
                    // A temp table comes first for a name without a schema;
                    // rsqlite does not keep a trigger in the temp schema.
                    if self.temp_has(&create.table, ObjectKind::Table)? {
                        return Err(Error::Unsupported("a trigger on a temp table".into()));
                    }
                    self.change(Target::Main, |pager| run_create_trigger(pager, &create))?
                }
                Statement::DropTrigger(drop) => {
                    self.change(Target::Main, |pager| run_drop_trigger(pager, &drop))?
                }
                Statement::AlterTable(alter) => {
                    let target = self.target(alter.schema, &alter.table)?;
                    self.change(target, |pager| run_alter_table(pager, &alter))?
                }
                Statement::Insert(insert) => {
                    let own = self.target(insert.schema, &insert.table)?;
                    let mut tables = Vec::new();
                    insert_tables(&insert, &mut tables);
                    let target = self.common_target(Some(own), &tables)?;
                    let mut returned = None;
                    self.change(target, |pager| {
                        returned = run_insert(pager, &insert)?;
                        Ok(())
                    })?;
                    if let Some(result) = returned {
                        each(result);
                    }
                }
                Statement::Delete(delete) => {
                    let own = self.target(delete.schema, &delete.table)?;
                    let mut tables = Vec::new();
                    delete_tables(&delete, &mut tables);
                    let target = self.common_target(Some(own), &tables)?;
                    let mut returned = None;
                    self.change(target, |pager| {
                        returned = run_delete(pager, &delete)?;
                        Ok(())
                    })?;
                    if let Some(result) = returned {
                        each(result);
                    }
                }
                Statement::Update(update) => {
                    let own = self.target(update.schema, &update.table)?;
                    let mut tables = Vec::new();
                    update_tables(&update, &mut tables);
                    let target = self.common_target(Some(own), &tables)?;
                    let mut returned = None;
                    self.change(target, |pager| {
                        returned = run_update(pager, &update)?;
                        Ok(())
                    })?;
                    if let Some(result) = returned {
                        each(result);
                    }
                }
                Statement::Pragma { name, value } => each(self.pragma(&name, value.as_deref())?),
                Statement::Vacuum => {
                    if self.explicit {
                        return Err(Error::Sql("cannot VACUUM from within a transaction".into()));
                    }
                    self.change(Target::Main, run_vacuum)?
                }
                Statement::Begin => self.transaction(false, "cannot start a transaction within")?,
                Statement::Commit => {
                    self.transaction(true, "cannot commit - no")?;
                    let main = self.pager.commit();
                    if self.pager.in_transaction() {
                        // Busy: the transaction stays, and COMMIT can run again.
                        self.explicit = true;
                        return main;
                    }
                    let temp = match self.temp.as_mut() {
                        Some(temp) => temp.commit(),
                        None => Ok(()),
                    };
                    main.and(temp)?
                }
                Statement::Rollback => {
                    self.transaction(true, "cannot rollback - no")?;
                    self.pager.rollback();
                    if let Some(temp) = self.temp.as_mut() {
                        temp.rollback();
                    }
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

    /// `PRAGMA wal_checkpoint`, with an optional mode.
    fn wal_checkpoint(&mut self, value: Option<&str>) -> Result<QueryResult> {
        let name = value.unwrap_or("passive");
        let mode = match name.to_ascii_lowercase().as_str() {
            "passive" => CheckpointMode::Passive,
            "full" => CheckpointMode::Full,
            "restart" => CheckpointMode::Restart,
            "truncate" => CheckpointMode::Truncate,
            _ => {
                let feature = format!("PRAGMA wal_checkpoint = {name}");
                return Err(Error::Unsupported(feature));
            }
        };
        if self.explicit && self.pager.is_used() {
            return Err(Error::Sql("database table is locked".into()));
        }
        wal_checkpoint(&mut self.pager, mode)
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

    /// The temp pager. It is made at the first call: an empty database in memory.
    fn temp_pager(&mut self) -> Result<&mut Pager> {
        if self.temp.is_none() {
            self.temp = Some(Pager::from_storage(Box::new(MemStorage::new(Vec::new())))?);
        }
        Ok(self.temp.as_mut().expect("the temp pager was just made"))
    }

    /// The pager of `target`.
    fn pager_of(&mut self, target: Target) -> Result<&mut Pager> {
        match target {
            Target::Main => Ok(&mut self.pager),
            Target::Temp => self.temp_pager(),
        }
    }

    /// True when the temp pager exists and its schema has an object of `kind`
    /// called `name` (no case). It does not make the temp pager.
    fn temp_has(&mut self, name: &str, kind: ObjectKind) -> Result<bool> {
        let Some(temp) = self.temp.as_mut() else {
            return Ok(false);
        };
        let entries = read_schema(temp)?;
        Ok(entries
            .iter()
            .any(|e| e.kind == kind && e.name.eq_ignore_ascii_case(name)))
    }

    /// The pager of one table name: rule 2 of the spec.
    fn target(&mut self, schema: SchemaName, name: &str) -> Result<Target> {
        Ok(match schema {
            SchemaName::Temp => Target::Temp,
            SchemaName::Main => {
                if is_temp_schema_name(name) {
                    return Err(Error::Sql(format!("no such table: main.{name}")));
                }
                Target::Main
            }
            SchemaName::Unspecified => {
                if is_temp_schema_name(name) || self.temp_has(name, ObjectKind::Table)? {
                    Target::Temp
                } else {
                    Target::Main
                }
            }
        })
    }

    /// The one pager of a statement: rule 4 of the spec. `own` is the pager of
    /// the target table of a DML statement, or `None`.
    fn common_target(&mut self, own: Option<Target>, tables: &[TableName]) -> Result<Target> {
        let mut found = own;
        for (schema, name) in tables {
            let target = self.target(*schema, name)?;
            if found.is_some_and(|other| other != target) {
                return Err(Error::Unsupported(
                    "a statement over the main and the temp database".into(),
                ));
            }
            found = Some(target);
        }
        Ok(found.unwrap_or(Target::Main))
    }

    /// Run one statement that changes the database. Without `BEGIN`, the
    /// statement is one transaction. Inside `BEGIN`, the statement stays in
    /// the open transaction of its pager.
    fn change(&mut self, target: Target, run: impl FnOnce(&mut Pager) -> Result<()>) -> Result<()> {
        let explicit = self.explicit;
        let (result, rolled_back) = match target {
            Target::Main => change_in(&mut self.pager, explicit, run),
            Target::Temp => change_in(self.temp_pager()?, explicit, run),
        };
        if rolled_back {
            // `OR ROLLBACK` ends the transaction, as `ROLLBACK` does.
            self.explicit = false;
            self.pager.rollback();
            if let Some(temp) = self.temp.as_mut() {
                temp.rollback();
            }
        }
        result
    }
}

/// The body of `Database::change` for one pager: with `explicit` true, the
/// transaction stays open after the statement. The flag tells whether the
/// statement rolled back the whole transaction (`OR ROLLBACK`); the caller
/// then drops every pager's transaction.
fn change_in(
    pager: &mut Pager,
    explicit: bool,
    run: impl FnOnce(&mut Pager) -> Result<()>,
) -> (Result<()>, bool) {
    if let Err(error) = pager.begin_statement() {
        return (Err(error), false);
    }
    let result = run(pager);
    let on_error = pager.take_on_error();
    if result.is_err() && on_error == OnError::Rollback {
        pager.rollback();
        return (result, true);
    }
    // `OR FAIL` keeps the changes of the statement made before the error.
    let keep = result.is_ok() || on_error == OnError::Keep;
    pager.end_statement(keep);
    if explicit {
        return (result, false);
    }
    if !keep {
        pager.rollback();
        return (result, false);
    }
    let committed = pager.commit();
    // A busy commit leaves the transaction open: drop it.
    pager.rollback();
    match result {
        Ok(()) => (committed, false),
        Err(error) => (Err(error), false),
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

    fn rows(db: &mut Database, sql: &str) -> Vec<Vec<Value>> {
        db.query(sql).unwrap().rows
    }

    /// The text of the `Error::Unsupported` that `sql` gives.
    fn unsupported(db: &mut Database, sql: &str) -> String {
        let error = db.query(sql).unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)), "{sql}: {error:?}");
        let text = error.to_string();
        text.strip_prefix("unsupported: ")
            .expect("the text of an unsupported error")
            .to_string()
    }

    fn int(n: i64) -> Vec<Value> {
        vec![Value::Integer(n)]
    }

    fn sql_error(db: &mut Database, sql: &str) -> String {
        let error = db.query(sql).unwrap_err();
        assert!(matches!(error, Error::Sql(_)), "{sql}: {error:?}");
        error.to_string()
    }

    #[test]
    fn query_with_and_execute_with_bind_values() {
        let mut db = memory();
        db.execute_with("CREATE TABLE t(a)", &[]).unwrap();
        db.execute_with("INSERT INTO t VALUES (?)", &[Value::Integer(5)])
            .unwrap();
        let result = db
            .query_with("SELECT a FROM t WHERE a = ?", &[Value::Integer(5)])
            .unwrap();
        assert_eq!(result.rows, vec![int(5)]);
    }

    #[test]
    fn execute_with_a_select_drops_its_rows() {
        let mut db = memory();
        db.execute_with("CREATE TABLE t(a); INSERT INTO t VALUES (1), (2)", &[])
            .unwrap();
        db.execute_with("SELECT a FROM t", &[]).unwrap();
        assert_eq!(rows(&mut db, "SELECT count(*) FROM t"), vec![int(2)]);
    }

    #[test]
    fn a_named_parameter_that_is_used_twice_has_one_number() {
        let mut db = memory();
        let result = db
            .query_with("SELECT :a, :a, ?", &[Value::Integer(7), Value::Integer(8)])
            .unwrap();
        let row = vec![Value::Integer(7), Value::Integer(7), Value::Integer(8)];
        assert_eq!(result.rows, vec![row]);
    }

    #[test]
    fn a_statement_inside_a_transaction_has_the_reference_errors() {
        let mut db = memory();
        assert_eq!(
            rows(&mut db, "PRAGMA journal_mode"),
            vec![vec![Value::Text("delete".into())]]
        );
        db.query("BEGIN").unwrap();
        assert_eq!(
            sql_error(&mut db, "BEGIN"),
            "cannot start a transaction within a transaction"
        );
        assert_eq!(
            sql_error(&mut db, "VACUUM"),
            "cannot VACUUM from within a transaction"
        );
        assert_eq!(
            sql_error(&mut db, "PRAGMA journal_mode = wal"),
            "cannot change into wal mode from within a transaction"
        );
        db.query("COMMIT").unwrap();
        assert_eq!(
            sql_error(&mut db, "COMMIT"),
            "cannot commit - no transaction is active"
        );
        assert_eq!(
            sql_error(&mut db, "ROLLBACK"),
            "cannot rollback - no transaction is active"
        );
    }

    #[test]
    fn journal_mode_delete_on_a_delete_database_changes_nothing() {
        let mut db = memory();
        assert_eq!(
            rows(&mut db, "PRAGMA journal_mode = delete"),
            vec![vec![Value::Text("delete".into())]]
        );
    }

    #[test]
    fn a_wal_database_cannot_leave_wal_mode_within_a_transaction() {
        let path = std::env::temp_dir().join(format!("rsqlite-db-wal-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut db = Database::open(&path).unwrap();
        db.query("CREATE TABLE t(a)").unwrap();
        assert_eq!(
            rows(&mut db, "PRAGMA journal_mode = wal"),
            vec![vec![Value::Text("wal".into())]]
        );
        db.query("BEGIN").unwrap();
        assert_eq!(
            sql_error(&mut db, "PRAGMA journal_mode = delete"),
            "cannot change out of wal mode from within a transaction"
        );
        db.query("COMMIT").unwrap();
        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn create_index_on_a_view_is_unsupported() {
        let mut db = memory();
        db.query("CREATE TABLE t(a); CREATE VIEW v AS SELECT a FROM t")
            .unwrap();
        assert_eq!(unsupported(&mut db, "CREATE INDEX i ON v(a)"), "a view");
    }

    const MIXED: &str = "a statement over the main and the temp database";

    #[test]
    fn a_temp_table_hides_the_main_table_and_is_not_saved() {
        let mut db = memory();
        db.query(
            "CREATE TABLE t(a); INSERT INTO t VALUES (1); CREATE TEMP TABLE t(a); INSERT INTO t VALUES (2);",
        )
        .unwrap();
        assert_eq!(rows(&mut db, "SELECT a FROM t"), vec![int(2)]);
        assert_eq!(rows(&mut db, "SELECT a FROM main.t"), vec![int(1)]);
        assert_eq!(rows(&mut db, "SELECT a FROM temp.t"), vec![int(2)]);
        assert_eq!(rows(&mut db, "SELECT a FROM temporary.t"), vec![int(2)]);
        assert_eq!(
            rows(&mut db, "SELECT name FROM sqlite_schema"),
            vec![vec![Value::Text("t".into())]]
        );
    }

    #[test]
    fn a_select_over_both_databases_is_unsupported() {
        let mut db = memory();
        db.query("CREATE TABLE m(a); CREATE TEMP TABLE n(a);")
            .unwrap();
        for sql in [
            "SELECT * FROM m, n",
            "SELECT * FROM (SELECT * FROM n), m",
            "SELECT a FROM m WHERE a IN (SELECT a FROM n)",
            "SELECT a FROM m WHERE EXISTS (SELECT 1 FROM temp.n)",
        ] {
            assert_eq!(unsupported(&mut db, sql), MIXED, "{sql}");
        }
    }

    #[test]
    fn a_compound_select_uses_the_pager_of_its_tables() {
        let mut db = memory();
        db.query(
            "CREATE TABLE t(a); INSERT INTO t VALUES (1); CREATE TEMP TABLE t(a); INSERT INTO t VALUES (2);",
        )
        .unwrap();
        assert_eq!(
            rows(&mut db, "SELECT a FROM temp.t UNION SELECT a FROM temp.t"),
            vec![int(2)]
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT a FROM main.t UNION ALL SELECT a FROM main.t"
            ),
            vec![int(1), int(1)]
        );
        assert_eq!(
            unsupported(&mut db, "SELECT a FROM temp.t UNION SELECT a FROM main.t"),
            MIXED
        );
    }

    #[test]
    fn insert_select_uses_the_pager_of_its_source() {
        let mut db = memory();
        db.query(
            "CREATE TABLE m(a); CREATE TEMP TABLE t(a); INSERT INTO t VALUES (7); CREATE TEMP TABLE u(a);",
        )
        .unwrap();
        db.query("INSERT INTO u SELECT a FROM t").unwrap();
        assert_eq!(rows(&mut db, "SELECT a FROM u"), vec![int(7)]);
        assert_eq!(
            unsupported(&mut db, "INSERT INTO m SELECT a FROM temp.t"),
            MIXED
        );
        assert!(rows(&mut db, "SELECT a FROM m").is_empty());
    }

    #[test]
    fn a_subquery_uses_the_pager_of_its_tables() {
        let mut db = memory();
        db.query("CREATE TABLE m(a); INSERT INTO m VALUES (7); CREATE TEMP TABLE t(a); INSERT INTO t VALUES (5);")
            .unwrap();
        assert_eq!(rows(&mut db, "SELECT (SELECT max(a) FROM t)"), vec![int(5)]);
        assert_eq!(
            unsupported(&mut db, "UPDATE m SET a = (SELECT a FROM temp.t)"),
            MIXED
        );
        assert_eq!(
            unsupported(&mut db, "DELETE FROM m WHERE EXISTS (SELECT 1 FROM t)"),
            MIXED
        );
        assert_eq!(rows(&mut db, "SELECT a FROM m"), vec![int(7)]);
    }

    #[test]
    fn a_view_reads_main_and_cannot_name_temp() {
        let mut db = memory();
        db.query("CREATE TABLE t(a); INSERT INTO t VALUES (1); CREATE VIEW v AS SELECT a FROM t; CREATE TEMP TABLE t(a); INSERT INTO t VALUES (2);")
            .unwrap();
        assert_eq!(rows(&mut db, "SELECT a FROM v"), vec![int(1)]);
        assert_eq!(rows(&mut db, "SELECT a FROM t"), vec![int(2)]);
        let view_error = |db: &mut Database, sql: &str| {
            let error = db.query(sql).unwrap_err();
            assert!(matches!(error, Error::Sql(_)), "{sql}: {error:?}");
            error.to_string()
        };
        assert_eq!(
            view_error(&mut db, "CREATE VIEW w AS SELECT a FROM temp.t"),
            "view w cannot reference objects in database temp"
        );
        assert_eq!(
            view_error(
                &mut db,
                "CREATE VIEW IF NOT EXISTS w AS SELECT 1 WHERE EXISTS (SELECT 1 FROM temporary.t)"
            ),
            "view w cannot reference objects in database temp"
        );
        db.query("CREATE VIEW x AS SELECT a FROM main.t").unwrap();
    }

    #[test]
    fn drop_view_with_a_temp_table_of_that_name() {
        let mut db = memory();
        db.query("CREATE TABLE m(a); CREATE VIEW v AS SELECT a FROM m; CREATE TEMP TABLE v(a);")
            .unwrap();
        assert_eq!(
            db.query("DROP VIEW v").unwrap_err().to_string(),
            "use DROP TABLE to delete table v"
        );
        db.query("DROP TABLE v").unwrap();
        db.query("DROP VIEW v").unwrap();
    }

    #[test]
    fn an_index_name_may_repeat_and_drop_index_takes_temp_first() {
        let mut db = memory();
        db.query("CREATE TABLE m(a); CREATE TEMP TABLE t(a); CREATE INDEX i ON m(a); CREATE INDEX i ON t(a);")
            .unwrap();
        db.query("DROP INDEX i").unwrap();
        db.query("CREATE INDEX i ON t(a)").unwrap();
        assert!(db.query("CREATE INDEX i ON m(a)").is_err());
    }

    #[test]
    fn a_temp_change_inside_begin_works() {
        let mut db = memory();
        db.query("BEGIN; CREATE TEMP TABLE n(a); INSERT INTO n VALUES (1), (2);")
            .unwrap();
        assert_eq!(
            rows(&mut db, "SELECT a FROM n ORDER BY a"),
            vec![int(1), int(2)]
        );
        db.query("COMMIT;").unwrap();
        assert_eq!(
            rows(&mut db, "SELECT a FROM n ORDER BY a"),
            vec![int(1), int(2)]
        );
    }

    #[test]
    fn rollback_undoes_a_temp_create_and_insert() {
        let mut db = memory();
        db.query("BEGIN; CREATE TEMP TABLE n(a); INSERT INTO n VALUES (1); ROLLBACK;")
            .unwrap();
        assert_eq!(
            db.query("SELECT a FROM n").unwrap_err().to_string(),
            "no such table: n"
        );
        db.query("CREATE TEMP TABLE n(a)").unwrap();
    }

    #[test]
    fn rollback_keeps_the_temp_table_made_before_begin() {
        let mut db = memory();
        db.query("CREATE TEMP TABLE n(a); INSERT INTO n VALUES (1);")
            .unwrap();
        db.query("BEGIN; INSERT INTO n VALUES (2); DELETE FROM n WHERE a = 1; ROLLBACK;")
            .unwrap();
        assert_eq!(rows(&mut db, "SELECT a FROM n"), vec![int(1)]);
    }

    #[test]
    fn rollback_undoes_both_pagers() {
        let mut db = memory();
        db.query("CREATE TABLE m(a); INSERT INTO m VALUES (1); CREATE TEMP TABLE n(a); INSERT INTO n VALUES (10);")
            .unwrap();
        db.query(
            "BEGIN; INSERT INTO m VALUES (2); INSERT INTO n VALUES (20); UPDATE n SET a = 11 WHERE a = 10; ROLLBACK;",
        )
        .unwrap();
        assert_eq!(rows(&mut db, "SELECT a FROM m"), vec![int(1)]);
        assert_eq!(rows(&mut db, "SELECT a FROM n"), vec![int(10)]);
    }

    #[test]
    fn commit_keeps_both_pagers() {
        let mut db = memory();
        db.query("CREATE TABLE m(a); INSERT INTO m VALUES (1); CREATE TEMP TABLE n(a); INSERT INTO n VALUES (10);")
            .unwrap();
        db.query(
            "BEGIN; INSERT INTO m VALUES (2); INSERT INTO n VALUES (20); UPDATE n SET a = 11 WHERE a = 10; COMMIT;",
        )
        .unwrap();
        assert_eq!(
            rows(&mut db, "SELECT a FROM m ORDER BY a"),
            vec![int(1), int(2)]
        );
        assert_eq!(
            rows(&mut db, "SELECT a FROM n ORDER BY a"),
            vec![int(11), int(20)]
        );
    }

    #[test]
    fn a_failed_temp_statement_inside_begin_keeps_the_transaction() {
        let mut db = memory();
        db.query("BEGIN; CREATE TEMP TABLE n(a NOT NULL); INSERT INTO n VALUES (1);")
            .unwrap();
        assert!(db.query("INSERT INTO n VALUES (2), (NULL)").is_err());
        assert_eq!(rows(&mut db, "SELECT a FROM n"), vec![int(1)]);
        db.query("COMMIT;").unwrap();
        assert_eq!(rows(&mut db, "SELECT a FROM n"), vec![int(1)]);
    }

    #[test]
    fn commit_after_a_temp_only_transaction_and_a_second_begin() {
        let mut db = memory();
        db.query("BEGIN; CREATE TEMP TABLE n(a); COMMIT; BEGIN; INSERT INTO n VALUES (5); ROLLBACK; BEGIN; INSERT INTO n VALUES (6); COMMIT;")
            .unwrap();
        assert_eq!(rows(&mut db, "SELECT a FROM n"), vec![int(6)]);
    }

    #[test]
    fn a_mixed_statement_inside_begin_is_still_unsupported() {
        let mut db = memory();
        db.query("CREATE TABLE m(a); CREATE TEMP TABLE n(a); BEGIN;")
            .unwrap();
        assert_eq!(
            unsupported(&mut db, "SELECT a FROM m UNION SELECT a FROM n"),
            MIXED
        );
        db.query("ROLLBACK;").unwrap();
    }

    #[test]
    fn temp_table_takes_each_single_table_statement() {
        let mut db = memory();
        db.query(
            "CREATE TEMP TABLE u(a, b); INSERT INTO u VALUES (1,'x'),(2,'y'); UPDATE u SET b = 'z' WHERE a = 1; DELETE FROM u WHERE a = 2; CREATE INDEX ui ON u(a); ALTER TABLE u RENAME TO w;",
        )
        .unwrap();
        assert_eq!(
            rows(&mut db, "SELECT a, b FROM w"),
            vec![vec![Value::Integer(1), Value::Text("z".into())]]
        );
        db.query("DROP INDEX ui").unwrap();
        db.query("DROP TABLE w").unwrap();
        assert_eq!(
            db.query("SELECT * FROM w").unwrap_err().to_string(),
            "no such table: w"
        );
    }

    #[test]
    fn a_failed_temp_statement_changes_nothing() {
        let mut db = memory();
        db.query("CREATE TEMP TABLE n(a NOT NULL); INSERT INTO n VALUES (1);")
            .unwrap();
        assert!(db.query("INSERT INTO n VALUES (2), (NULL)").is_err());
        assert_eq!(rows(&mut db, "SELECT a FROM n"), vec![int(1)]);
    }

    #[test]
    fn an_unknown_schema_is_an_error() {
        let mut db = memory();
        assert_eq!(
            db.query("CREATE TABLE nosuch.t(a)")
                .unwrap_err()
                .to_string(),
            "unknown database nosuch"
        );
    }

    #[test]
    fn the_temp_database_ends_with_the_database() {
        let storage = MemStorage::new(Vec::new());
        let copy = storage.clone();
        let mut db = Database::from_storage(Box::new(storage)).unwrap();
        db.query("CREATE TABLE m(a); CREATE TEMP TABLE n(a); INSERT INTO n VALUES (1);")
            .unwrap();
        drop(db);
        let mut reopened = Database::from_storage(Box::new(MemStorage::new(copy.bytes()))).unwrap();
        assert_eq!(
            rows(&mut reopened, "SELECT name FROM sqlite_schema"),
            vec![vec![Value::Text("m".into())]]
        );
        assert_eq!(
            reopened.query("SELECT * FROM n").unwrap_err().to_string(),
            "no such table: n"
        );
    }

    #[test]
    fn the_schema_name_main_still_works() {
        let mut db = memory();
        db.query("CREATE TABLE t(a); INSERT INTO main.t VALUES (5)")
            .unwrap();
        assert_eq!(
            db.query("SELECT a FROM main.t").unwrap().rows,
            vec![vec![Value::Integer(5)]]
        );
        db.query("ALTER TABLE main.t RENAME TO u").unwrap();
        db.query("DROP TABLE main.u").unwrap();
    }

    #[test]
    fn a_parse_error_comes_before_the_temp_error() {
        let mut db = memory();
        assert_eq!(
            db.query("CREATE TEMP TABLE main.t(a)")
                .unwrap_err()
                .to_string(),
            "temporary table name must be unqualified"
        );
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    const TEMP_SETUP: &str =
        "CREATE TABLE m(a); CREATE TEMP TABLE t(a, b); CREATE INDEX ti ON t(a);";

    #[test]
    fn sqlite_temp_schema_lists_the_temp_objects() {
        let mut db = memory();
        db.query(TEMP_SETUP).unwrap();
        for name in [
            "sqlite_temp_schema",
            "sqlite_temp_master",
            "temp.sqlite_schema",
            "temp.sqlite_master",
            "TEMP.SQLITE_TEMP_SCHEMA",
        ] {
            assert_eq!(
                rows(
                    &mut db,
                    &format!("SELECT type, name, tbl_name, rootpage, sql FROM {name}")
                ),
                vec![
                    vec![
                        text("table"),
                        text("t"),
                        text("t"),
                        Value::Integer(2),
                        text("CREATE TABLE t(a, b)"),
                    ],
                    vec![
                        text("index"),
                        text("ti"),
                        text("t"),
                        Value::Integer(3),
                        text("CREATE INDEX ti ON t(a)"),
                    ],
                ],
                "{name}"
            );
        }
    }

    #[test]
    fn sqlite_schema_does_not_list_a_temp_object() {
        let mut db = memory();
        db.query(TEMP_SETUP).unwrap();
        for name in ["sqlite_schema", "sqlite_master", "main.sqlite_master"] {
            assert_eq!(
                rows(&mut db, &format!("SELECT name FROM {name}")),
                vec![vec![text("m")]],
                "{name}"
            );
        }
    }

    #[test]
    fn sqlite_temp_schema_is_empty_before_a_temp_statement() {
        let mut db = memory();
        assert!(rows(&mut db, "SELECT * FROM sqlite_temp_schema").is_empty());
    }

    #[test]
    fn sqlite_temp_schema_is_gone_when_the_temp_table_is_dropped() {
        let mut db = memory();
        db.query(TEMP_SETUP).unwrap();
        db.query("DROP TABLE t").unwrap();
        assert!(rows(&mut db, "SELECT name FROM sqlite_temp_schema").is_empty());
    }

    #[test]
    fn main_cannot_name_the_temp_schema_table() {
        let mut db = memory();
        db.query(TEMP_SETUP).unwrap();
        for name in ["sqlite_temp_schema", "sqlite_temp_master"] {
            assert_eq!(
                db.query(&format!("SELECT * FROM main.{name}"))
                    .unwrap_err()
                    .to_string(),
                format!("no such table: main.{name}")
            );
        }
    }

    #[test]
    fn a_statement_over_both_schema_tables_is_unsupported() {
        let mut db = memory();
        db.query(TEMP_SETUP).unwrap();
        assert_eq!(
            unsupported(
                &mut db,
                "SELECT name FROM sqlite_schema UNION SELECT name FROM sqlite_temp_schema"
            ),
            MIXED
        );
    }

    #[test]
    fn the_temp_schema_table_is_read_only() {
        let mut db = memory();
        db.query(TEMP_SETUP).unwrap();
        assert!(matches!(
            db.query("INSERT INTO sqlite_temp_schema VALUES ('a', 'b', 'c', 1, 'd')"),
            Err(Error::Sql(_))
        ));
        assert_eq!(
            db.query("CREATE INDEX x ON sqlite_temp_schema(name)")
                .unwrap_err()
                .to_string(),
            "table sqlite_temp_schema may not be indexed"
        );
    }
}
