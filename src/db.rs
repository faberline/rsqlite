//! The database connection: the public way to run SQL.

use std::path::Path;

use crate::error::{Error, Result};
use crate::exec::{number_to_text, run_create_table, run_insert, run_select, QueryResult};
use crate::sql::{parse_statement, Statement};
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
}

impl Database {
    /// Open the database file at `path`. A file that does not exist is an
    /// empty database.
    pub fn open(path: impl AsRef<Path>) -> Result<Database> {
        Ok(Database {
            pager: Pager::open(path)?,
        })
    }

    /// Open a database that is in `storage`.
    pub fn from_storage(storage: Box<dyn Storage>) -> Result<Database> {
        Ok(Database {
            pager: Pager::from_storage(storage)?,
        })
    }

    /// Run the statements in `sql` and give the rows of the last `SELECT`.
    ///
    /// The result has no columns and no rows when `sql` has no `SELECT`.
    /// `CREATE TABLE` and `INSERT` change the database. Each of them is one
    /// transaction: when the statement gives an error, it changes nothing.
    /// The statements before it stay.
    pub fn query(&mut self, sql: &str) -> Result<QueryResult> {
        let mut result = QueryResult {
            columns: Vec::new(),
            rows: Vec::new(),
        };
        self.pager.refresh()?;
        let mut from = 0;
        while let Some((statement, next)) = parse_statement(sql, from)? {
            from = next;
            match statement {
                Statement::Select(select) => result = run_select(&mut self.pager, &select)?,
                Statement::CreateTable(create) => {
                    self.change(|pager| run_create_table(pager, &create))?
                }
                Statement::Insert(insert) => self.change(|pager| run_insert(pager, &insert))?,
                _ => {
                    let feature = "DELETE, UPDATE and the transaction statements";
                    return Err(Error::Unsupported(feature.to_string()));
                }
            };
        }
        Ok(result)
    }

    /// Run one statement that changes the database, as one transaction.
    fn change(&mut self, run: impl FnOnce(&mut Pager) -> Result<()>) -> Result<()> {
        self.pager.begin()?;
        match run(&mut self.pager) {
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
}
