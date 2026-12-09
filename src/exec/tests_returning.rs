//! Unit tests of the `RETURNING` list of `INSERT`, `UPDATE` and `DELETE`.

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

const TWO_ROWS: &str =
    "CREATE TABLE t(id INTEGER PRIMARY KEY, a); INSERT INTO t VALUES (1, 10), (2, 20);";

#[test]
fn update_returning_gives_the_new_values() {
    let mut db = database(TWO_ROWS);
    let result = db.query("UPDATE t SET a = a + 1 RETURNING id, a").unwrap();
    assert_eq!(result.columns, ["id", "a"]);
    assert_eq!(
        result.rows,
        vec![
            vec![Value::Integer(1), Value::Integer(11)],
            vec![Value::Integer(2), Value::Integer(21)],
        ]
    );
    let rows = db.query("SELECT a FROM t").unwrap().rows;
    assert_eq!(
        rows,
        vec![vec![Value::Integer(11)], vec![Value::Integer(21)]]
    );
}

#[test]
fn delete_returning_gives_the_old_values() {
    let mut db = database(TWO_ROWS);
    let result = db.query("DELETE FROM t WHERE id = 2 RETURNING *").unwrap();
    assert_eq!(result.columns, ["id", "a"]);
    assert_eq!(
        result.rows,
        vec![vec![Value::Integer(2), Value::Integer(20)]]
    );
    let rows = db.query("SELECT id FROM t").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)]]);
}

#[test]
fn update_and_delete_returning_check_the_list_first() {
    let mut db = database(TWO_ROWS);
    sql_error(&mut db, "UPDATE t SET a = 5 RETURNING count(*)");
    assert!(sql_error(&mut db, "DELETE FROM t RETURNING (SELECT 1)").starts_with("unsupported"));
    let rows = db.query("SELECT count(*), sum(a) FROM t").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(2), Value::Integer(30)]]);
}
