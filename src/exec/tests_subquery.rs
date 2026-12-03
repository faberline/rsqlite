//! Unit tests of subqueries: the value of each form, and the errors. The
//! expected rows are worked out by hand; `tests/it/subquery.rs` compares the
//! same queries with SQLite.

use crate::value::Value;
use crate::{display_value, Database, MemStorage};

const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT); \
     INSERT INTO t VALUES (1, 10, 'x'), (2, 20, 'y'), (3, 30, NULL), (4, 20, 'z'); \
     CREATE TABLE e(n INTEGER);";

fn database() -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(SETUP).unwrap();
    db
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_string(),
        other => display_value(other),
    }
}

fn show(db: &mut Database, sql: &str) -> Vec<String> {
    db.query(sql)
        .unwrap()
        .rows
        .iter()
        .map(|row| row.iter().map(cell).collect::<Vec<_>>().join("|"))
        .collect()
}

fn error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

#[test]
fn a_scalar_subquery_is_the_value_in_each_position() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT id, (SELECT max(a) FROM t) FROM t ORDER BY id"
        ),
        ["1|30", "2|30", "3|30", "4|30"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT id FROM t WHERE a = (SELECT min(a) FROM t WHERE a > 10) ORDER BY id"
        ),
        ["2", "4"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT id FROM t WHERE a > (SELECT avg(a) FROM t) ORDER BY id"
        ),
        ["3"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT abs((SELECT -5)), sum((SELECT 2)) FROM t LIMIT 1"
        ),
        ["5|8"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT CASE WHEN (SELECT count(*) FROM t) > 3 THEN 'many' ELSE 'few' END"
        ),
        ["many"]
    );
    assert_eq!(
        show(&mut db, "SELECT (SELECT (SELECT max(a) FROM t) + 1)"),
        ["31"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT (SELECT 7), (SELECT 'k'), (SELECT NULL), (SELECT 1.5)"
        ),
        ["7|k|NULL|1.5"]
    );
}

#[test]
fn a_subquery_in_order_by_and_group_by_is_a_value_not_a_position() {
    let mut db = database();
    assert_eq!(
        show(&mut db, "SELECT id FROM t ORDER BY (SELECT 5) - id"),
        ["4", "3", "2", "1"]
    );
    assert_eq!(
        show(&mut db, "SELECT id FROM t ORDER BY (SELECT 2), id DESC"),
        ["4", "3", "2", "1"]
    );
    assert_eq!(
        show(&mut db, "SELECT count(*) FROM t GROUP BY (SELECT 1)"),
        ["4"]
    );
}

#[test]
fn no_row_is_null_and_the_first_row_is_used() {
    let mut db = database();
    assert_eq!(show(&mut db, "SELECT (SELECT n FROM e)"), ["NULL"]);
    assert_eq!(
        show(&mut db, "SELECT (SELECT a FROM t WHERE id > 100)"),
        ["NULL"]
    );
    assert_eq!(
        show(&mut db, "SELECT (SELECT a FROM t ORDER BY id)"),
        ["10"]
    );
    assert_eq!(
        show(&mut db, "SELECT (SELECT a FROM t ORDER BY id DESC)"),
        ["20"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT (SELECT b FROM t ORDER BY a DESC, id LIMIT 1)"
        ),
        ["NULL"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT (SELECT a FROM t ORDER BY id LIMIT 1 OFFSET 2)"
        ),
        ["30"]
    );
}

#[test]
fn exists_and_not_exists_give_one_or_zero() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT EXISTS (SELECT 1 FROM t), EXISTS (SELECT 1 FROM e)"
        ),
        ["1|0"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT NOT EXISTS (SELECT 1 FROM e), NOT EXISTS (SELECT 1 FROM t)"
        ),
        ["1|0"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT EXISTS (SELECT NULL), EXISTS (SELECT a, b FROM t)"
        ),
        ["1|1"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT id FROM t WHERE NOT EXISTS (SELECT 1 FROM e) AND id < 3 ORDER BY id"
        ),
        ["1", "2"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT EXISTS (SELECT 1 FROM t WHERE a = 20) + EXISTS (SELECT 1 FROM e)"
        ),
        ["1"]
    );
}

#[test]
fn a_subquery_with_two_columns_is_an_error() {
    let mut db = database();
    assert_eq!(
        error(&mut db, "SELECT (SELECT 1, 2)"),
        "sub-select returns 2 columns - expected 1"
    );
    assert_eq!(
        error(&mut db, "SELECT (SELECT * FROM t)"),
        "sub-select returns 3 columns - expected 1"
    );
}

#[test]
fn a_correlated_subquery_is_unsupported_and_a_wrong_name_is_not() {
    let mut db = database();
    db.query("CREATE TABLE u(b)").unwrap();
    assert!(
        error(&mut db, "SELECT (SELECT b FROM u WHERE b = a) FROM t")
            .contains("a correlated subquery")
    );
    assert!(error(
        &mut db,
        "SELECT id FROM t WHERE EXISTS (SELECT 1 FROM e WHERE n = a)"
    )
    .contains("a correlated subquery"));
    // A qualified name of an outer table is correlated too.
    assert!(
        error(&mut db, "SELECT (SELECT b FROM u WHERE b = t.a) FROM t")
            .contains("a correlated subquery")
    );
    assert_eq!(
        error(&mut db, "SELECT (SELECT b FROM u WHERE b = zzz) FROM t"),
        "no such column: zzz"
    );
}

#[test]
fn a_subquery_in_a_statement_that_does_not_run_them_is_unsupported() {
    let mut db = database();
    for sql in [
        "INSERT INTO e VALUES ((SELECT 1))",
        "UPDATE t SET a = (SELECT 1)",
        "DELETE FROM t WHERE a = (SELECT 1)",
    ] {
        assert!(error(&mut db, sql).starts_with("unsupported"), "{sql}");
    }
    assert_eq!(show(&mut db, "SELECT count(*) FROM t"), ["4"]);
}
