//! Differential checks: the same SQL in rsqlite and in the reference program.

use crate::reference::{self, to_val, Val};
use rsqlite::Database;
use std::path::Path;

/// The rows that rsqlite gives for `sql`, or the text of its error.
pub fn rsqlite_rows(db: &Path, sql: &str) -> Result<Vec<Vec<Val>>, String> {
    let mut database = Database::open(db).map_err(|e| e.to_string())?;
    let result = database.query(sql).map_err(|e| e.to_string())?;
    let to_row = |row: &Vec<rsqlite::Value>| row.iter().map(to_val).collect();
    Ok(result.rows.iter().map(to_row).collect())
}

/// Run each query in rsqlite and in the reference program, and fail on the
/// first difference. Returns the number of queries.
///
/// The reference program runs all queries in one process. A marker row
/// before each query separates the results.
pub fn same_all(db: &Path, queries: &[String]) -> usize {
    let mut script = String::new();
    for (index, query) in queries.iter().enumerate() {
        script += &format!("SELECT '#query', {index};\n{query};\n");
    }
    let mut expected: Vec<Vec<Vec<Val>>> = Vec::new();
    for row in reference::query(db, &script).unwrap() {
        if row == [Val::Text("#query".into()), Val::Int(expected.len() as i64)] {
            expected.push(Vec::new());
        } else {
            expected.last_mut().unwrap().push(row);
        }
    }
    assert_eq!(expected.len(), queries.len());
    for (query, want) in queries.iter().zip(&expected) {
        let got = rsqlite_rows(db, query);
        assert_eq!(got.as_ref(), Ok(want), "{query}");
    }
    queries.len()
}

/// The same as [`same_all`], for queries in `&str`.
pub fn same(db: &Path, queries: &[&str]) -> usize {
    let queries: Vec<String> = queries.iter().map(|q| q.to_string()).collect();
    same_all(db, &queries)
}

/// Both programs must refuse `sql`, and the message of the reference program
/// must contain the message of rsqlite.
pub fn same_error(db: &Path, sql: &str) {
    let want = reference::query(db, sql).unwrap_err();
    let got = rsqlite_rows(db, sql).unwrap_err();
    assert!(
        want.contains(&got),
        "{sql}: rsqlite `{got}`, reference `{want}`"
    );
}

/// The names of the result columns must be the same. The query must give at
/// least one row, because the reference program prints no names without one.
pub fn same_names(db: &Path, sql: &str) {
    let script = format!(".headers on\n.mode list\n.separator \"\\t\"\n{sql};\n");
    let out = reference::run_script(db, &script).unwrap();
    let want: Vec<&str> = out.lines().next().unwrap().split('\t').collect();
    let got = Database::open(db).unwrap().query(sql).unwrap().columns;
    assert_eq!(got, want, "{sql}");
}
