//! Unit tests of the subqueries of a `SELECT`: the values, the errors and the
//! correlated subqueries.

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
fn a_scalar_subquery_gives_the_first_value() {
    let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (3);");
    let got = db.query("SELECT (SELECT max(a) FROM t), (SELECT a FROM t ORDER BY a DESC LIMIT 1)");
    assert_eq!(got.unwrap().rows[0].len(), 2);
    let rows = db
        .query("SELECT (SELECT max(a) FROM t) + 1 FROM t")
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0][0], crate::Value::Integer(4));
}

#[test]
fn exists_is_one_or_zero() {
    let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (NULL);");
    let rows = db
        .query("SELECT EXISTS (SELECT 1 FROM t), EXISTS (SELECT 1 FROM t WHERE a = 5)")
        .unwrap()
        .rows;
    assert_eq!(rows[0][0], crate::Value::Integer(1));
    assert_eq!(rows[0][1], crate::Value::Integer(0));
}

#[test]
fn a_two_column_subquery_is_an_error() {
    let mut db = database("CREATE TABLE t(a, b);");
    assert_eq!(
        sql_error(&mut db, "SELECT (SELECT 1, 2)"),
        "sub-select returns 2 columns - expected 1"
    );
}

#[test]
fn a_two_column_comparison_operand_is_a_row_value_error() {
    let mut db = database("CREATE TABLE t(a, b);");
    assert_eq!(
        sql_error(&mut db, "SELECT 1 FROM t WHERE a = (SELECT a, b FROM t)"),
        "row value misused"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "SELECT 1 FROM t WHERE (SELECT a, b FROM t) IS NULL"
        ),
        "row value misused"
    );
}

#[test]
fn a_correlated_subquery_is_unsupported() {
    let mut db = database("CREATE TABLE t(a); CREATE TABLE u(b);");
    assert_eq!(
        sql_error(&mut db, "SELECT (SELECT b FROM u WHERE b = a) FROM t"),
        "unsupported: a correlated subquery"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "SELECT a FROM t WHERE EXISTS (SELECT 1 FROM u WHERE b = a)"
        ),
        "unsupported: a correlated subquery"
    );
}

#[test]
fn a_wrong_column_name_is_not_correlated() {
    let mut db = database("CREATE TABLE t(a); CREATE TABLE u(b);");
    assert_eq!(
        sql_error(&mut db, "SELECT (SELECT b FROM u WHERE b = zzz) FROM t"),
        "no such column: zzz"
    );
}
