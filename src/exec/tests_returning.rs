//! Unit tests of `RETURNING` on `INSERT`, and the errors of `UPDATE` and
//! `DELETE` with `RETURNING`.

use crate::{Database, MemStorage, Value};

fn database(setup: &str) -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(setup).unwrap();
    db
}

fn sql_error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

fn int(value: i64) -> Value {
    Value::Integer(value)
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

#[test]
fn insert_returning_gives_the_stored_values() {
    let mut db = database("CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER DEFAULT 7, b TEXT)");
    let result = db
        .query("INSERT INTO t(b) VALUES ('p'), ('q') RETURNING id, a, b")
        .unwrap();
    assert_eq!(result.columns, ["id", "a", "b"]);
    assert_eq!(
        result.rows,
        vec![
            vec![int(1), int(7), text("p")],
            vec![int(2), int(7), text("q")]
        ]
    );
    // The affinity of the column is applied: '5' is stored as 5.
    let result = db
        .query("INSERT INTO t(id, a) VALUES (9, '5') RETURNING a, *")
        .unwrap();
    assert_eq!(result.rows, vec![vec![int(5), int(9), int(5), Value::Null]]);
}

#[test]
fn insert_returning_names_expressions_and_aliases() {
    let mut db = database("CREATE TABLE t(a INTEGER)");
    let result = db
        .query("INSERT INTO t VALUES (4) RETURNING a + 1 AS next, rowid")
        .unwrap();
    assert_eq!(result.columns[0], "next");
    assert_eq!(result.rows, vec![vec![int(5), int(1)]]);
}

#[test]
fn insert_select_and_default_values_return_their_rows() {
    let mut db = database(
        "CREATE TABLE t(a INTEGER DEFAULT 3); CREATE TABLE s(x); INSERT INTO s VALUES (1), (2)",
    );
    let result = db
        .query("INSERT INTO t SELECT x FROM s RETURNING a")
        .unwrap();
    assert_eq!(result.rows, vec![vec![int(1)], vec![int(2)]]);
    let result = db
        .query("INSERT INTO t DEFAULT VALUES RETURNING a")
        .unwrap();
    assert_eq!(result.rows, vec![vec![int(3)]]);
}

#[test]
fn an_ignored_row_gives_no_result_row() {
    let mut db = database("CREATE TABLE t(a INTEGER PRIMARY KEY); INSERT INTO t VALUES (1)");
    let result = db
        .query("INSERT OR IGNORE INTO t VALUES (1), (2) RETURNING a")
        .unwrap();
    assert_eq!(result.rows, vec![vec![int(2)]]);
}

#[test]
fn a_failing_insert_with_returning_changes_nothing() {
    let mut db = database("CREATE TABLE t(a INTEGER PRIMARY KEY); INSERT INTO t VALUES (1)");
    assert!(
        sql_error(&mut db, "INSERT INTO t VALUES (5), (1) RETURNING a")
            .starts_with("UNIQUE constraint failed")
    );
    let count = db.query("SELECT count(*) FROM t").unwrap().rows[0][0].clone();
    assert_eq!(count, int(1));
}

#[test]
fn a_bad_returning_expression_is_refused_before_any_row_is_written() {
    let mut db = database("CREATE TABLE t(a INTEGER)");
    assert!(sql_error(&mut db, "INSERT INTO t VALUES (1) RETURNING nosuch").contains("nosuch"));
    let count = db.query("SELECT count(*) FROM t").unwrap().rows[0][0].clone();
    assert_eq!(count, int(0));
}

#[test]
fn an_aggregate_in_returning_is_refused() {
    let mut db = database("CREATE TABLE t(a INTEGER)");
    assert!(
        sql_error(&mut db, "INSERT INTO t VALUES (1) RETURNING count(*)").contains("aggregate")
    );
}

#[test]
fn update_and_delete_with_returning_are_unsupported() {
    let mut db = database("CREATE TABLE t(a INTEGER); INSERT INTO t VALUES (1)");
    assert_eq!(
        sql_error(&mut db, "UPDATE t SET a = 2 RETURNING a"),
        "unsupported: UPDATE ... RETURNING"
    );
    assert_eq!(
        sql_error(&mut db, "DELETE FROM t RETURNING a"),
        "unsupported: DELETE ... RETURNING"
    );
    let count = db.query("SELECT a FROM t").unwrap().rows;
    assert_eq!(count, vec![vec![int(1)]]);
}
