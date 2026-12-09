//! Unit tests of the `RETURNING` list of `INSERT`.

use crate::value::Value;
use crate::{Database, MemStorage};

fn database(setup: &str) -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(setup).unwrap();
    db
}

fn sql_error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

#[test]
fn returning_gives_the_listed_columns() {
    let mut db = database("CREATE TABLE t(id INTEGER PRIMARY KEY, a, b DEFAULT 'd');");
    let result = db.query("INSERT INTO t(a) VALUES (5) RETURNING *").unwrap();
    assert_eq!(result.columns, ["id", "a", "b"]);
    assert_eq!(
        result.rows,
        vec![vec![
            Value::Integer(1),
            Value::Integer(5),
            Value::Text("d".into())
        ]]
    );
    let result = db
        .query("INSERT INTO t(a) VALUES (6), (7) RETURNING a + 1 AS n, rowid AS r")
        .unwrap();
    assert_eq!(result.columns, ["n", "r"]);
    assert_eq!(
        result.rows,
        vec![
            vec![Value::Integer(7), Value::Integer(2)],
            vec![Value::Integer(8), Value::Integer(3)],
        ]
    );
}

#[test]
fn returning_with_no_rows_keeps_the_names() {
    let mut db = database("CREATE TABLE t(a); CREATE TABLE u(a);");
    let result = db
        .query("INSERT INTO t(a) SELECT a FROM u RETURNING a, a * 2")
        .unwrap();
    assert_eq!(result.columns, ["a", "a * 2"]);
    assert!(result.rows.is_empty());
}

#[test]
fn returning_refuses_an_aggregate_and_a_subquery_before_any_write() {
    let mut db = database("CREATE TABLE t(a);");
    assert!(
        sql_error(&mut db, "INSERT INTO t VALUES (1) RETURNING count(*)")
            .contains("misuse of aggregate")
    );
    assert!(
        sql_error(&mut db, "INSERT INTO t VALUES (2) RETURNING (SELECT 1)")
            .starts_with("unsupported")
    );
    let count = db.query("SELECT count(*) FROM t").unwrap().rows;
    assert_eq!(count, vec![vec![Value::Integer(0)]]);
}

#[test]
fn update_and_delete_with_returning_are_unsupported() {
    let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    assert!(sql_error(&mut db, "UPDATE t SET a = 2 RETURNING a").starts_with("unsupported"));
    assert!(sql_error(&mut db, "DELETE FROM t RETURNING a").starts_with("unsupported"));
    let rows = db.query("SELECT a FROM t").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)]]);
}
