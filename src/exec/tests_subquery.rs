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

#[test]
fn a_view_in_the_outer_query_has_no_columns_for_the_check() {
    let mut db =
        database("CREATE TABLE t(a); CREATE TABLE e(n); CREATE VIEW v AS SELECT a FROM t;");
    assert_eq!(
        sql_error(&mut db, "SELECT (SELECT zzz FROM e) FROM v"),
        "no such column: zzz"
    );
}

#[test]
fn a_subquery_works_in_every_expression_form() {
    let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1), (2);");
    let row = db
        .query(
            "SELECT -(SELECT 1), ~(SELECT 1), NOT (SELECT 0), 'a' LIKE (SELECT 'a') ESCAPE (SELECT '!'), \
             CASE (SELECT 1) WHEN 1 THEN (SELECT 'y') ELSE (SELECT 'n') END, \
             (SELECT 2) IN (1, (SELECT 2)), CAST((SELECT '7') AS INTEGER), (SELECT 1) BETWEEN 0 AND 2",
        )
        .unwrap()
        .rows;
    let want = [
        crate::Value::Integer(-1),
        crate::Value::Integer(-2),
        crate::Value::Integer(1),
        crate::Value::Integer(1),
        crate::Value::Text("y".into()),
        crate::Value::Integer(1),
        crate::Value::Integer(7),
        crate::Value::Integer(1),
    ];
    assert_eq!(row, [want.to_vec()]);
    let concat = db
        .query("SELECT group_concat(a, (SELECT '-')) FROM t")
        .unwrap()
        .rows;
    assert_eq!(concat, [vec![crate::Value::Text("1-2".into())]]);
}
