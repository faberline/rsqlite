//! The aggregate functions of a `SELECT` without `GROUP BY`, compared with
//! the reference program.

use crate::differential::{same, same_all, same_error, same_names};
use crate::reference::{self, TempDir};
use crate::select::{kinds_db, VALUES};

const FUNCTIONS: [&str; 6] = ["count", "sum", "total", "avg", "min", "max"];
const COLUMNS: [&str; 6] = ["i", "r", "t", "b", "n", "x"];

#[test]
fn each_function_on_each_class() {
    let dir = TempDir::new("aggregate-classes");
    let db = kinds_db(&dir);
    let mut queries = Vec::new();
    for function in FUNCTIONS {
        for column in COLUMNS {
            queries.push(format!("SELECT {function}({column}) FROM kinds"));
            queries.push(format!(
                "SELECT {function}({column}) FROM kinds WHERE id > 3"
            ));
        }
        queries.push(format!("SELECT {function}(id) FROM kinds"));
    }
    queries.push("SELECT count(*) FROM kinds".into());
    queries.push("SELECT count(*) FROM kinds WHERE id > 3".into());
    assert_eq!(same_all(&db, &queries), queries.len());
    assert_eq!(VALUES.len(), 16);
}

#[test]
fn an_empty_table_has_one_row() {
    let dir = TempDir::new("aggregate-empty");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*), count(a), sum(a), total(a), avg(a), min(a), max(a) FROM empty",
            "SELECT count(*), count(i), sum(i), total(i), avg(i), min(i), max(i) \
             FROM kinds WHERE id < 0",
            "SELECT count(*) FROM empty WHERE 0",
            "SELECT i, count(*) FROM kinds WHERE id < 0",
            "SELECT count(*), sum(1), max(2) + 1",
            "SELECT count(*) > 1 AND NOT count(*) = 0 OR 1 FROM kinds",
            "SELECT count(*), sum(i) FROM kinds WHERE id < 0 ORDER BY 1",
        ],
    );
}

#[test]
fn an_expression_of_aggregates() {
    let dir = TempDir::new("aggregate-expr");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*) + 1, sum(i) * 2, -min(i) FROM kinds",
            "SELECT max(i) - min(i), avg(r) / 2 FROM kinds WHERE id > 1",
            "SELECT count(*) > 3, count(t) = 0 FROM kinds",
            "SELECT count(*) FROM kinds WHERE id > 3 LIMIT 1",
        ],
    );
}

#[test]
fn a_bare_column_next_to_min_or_max() {
    let dir = TempDir::new("aggregate-bare");
    let db = dir.file("bare.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a, b); INSERT INTO t VALUES (1, 30), (2, 10), (3, 20), (4, NULL);",
    )
    .unwrap();
    same(
        &db,
        &[
            "SELECT a, min(b) FROM t",
            "SELECT a, max(b) FROM t",
            "SELECT a, min(b) FROM t WHERE a > 2",
            "SELECT b, count(*) FROM t WHERE a < 3",
            "SELECT a, min(b) FROM t WHERE a > 9",
        ],
    );
}

#[test]
fn limit_and_offset_apply_to_the_one_row() {
    let dir = TempDir::new("aggregate-limit");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*) FROM kinds LIMIT 0",
            "SELECT count(*) FROM kinds LIMIT 1 OFFSET 1",
            "SELECT count(*) FROM kinds LIMIT 1 OFFSET 0",
            "SELECT count(*) FROM kinds LIMIT -1",
        ],
    );
}

#[test]
fn an_aggregate_with_order_by() {
    let dir = TempDir::new("aggregate-order");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*) FROM kinds ORDER BY 1",
            "SELECT count(*) FROM kinds ORDER BY count(*) DESC",
            "SELECT sum(i) AS s FROM kinds ORDER BY s",
        ],
    );
}

#[test]
fn the_names_of_the_result_columns() {
    let dir = TempDir::new("aggregate-names");
    let db = kinds_db(&dir);
    same_names(&db, "SELECT count(*) FROM kinds");
    same_names(&db, "SELECT sum(i) FROM kinds");
    same_names(&db, "SELECT max(i) AS m FROM kinds");
    same_names(&db, "SELECT sum( i ), count(i) + 1 FROM kinds");
}

#[test]
fn sum_of_reals_is_compensated() {
    let dir = TempDir::new("aggregate-reals");
    let db = dir.file("reals.db");
    let rows: Vec<String> = (0..10).map(|_| "(0.1)".to_string()).collect();
    reference::exec(
        &db,
        &format!(
            "CREATE TABLE t(r REAL); INSERT INTO t VALUES {};",
            rows.join(", ")
        ),
    )
    .unwrap();
    same(&db, &["SELECT sum(r), avg(r), total(r) FROM t"]);
}

#[test]
fn integer_overflow() {
    let dir = TempDir::new("aggregate-overflow");
    let db = dir.file("overflow.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a); INSERT INTO t VALUES (9223372036854775807), (9223372036854775807);",
    )
    .unwrap();
    same_error(&db, "SELECT sum(a) FROM t");
    same(&db, &["SELECT total(a), avg(a) FROM t"]);
}

#[test]
fn the_errors_have_the_words_of_the_reference() {
    let dir = TempDir::new("aggregate-errors");
    let db = kinds_db(&dir);
    for sql in [
        "SELECT i FROM kinds WHERE count(*) > 1",
        "SELECT sum(*) FROM kinds",
        "SELECT sum() FROM kinds",
        "SELECT count(count(*)) FROM kinds",
    ] {
        same_error(&db, sql);
    }
}
