//! The aggregate functions, compared with the reference program.

use crate::differential::{same, same_all, same_error, same_names};
use crate::reference::{self, TempDir};
use crate::select::{kinds_db, COLUMNS};

const FUNCTIONS: [&str; 6] = ["count", "sum", "total", "avg", "min", "max"];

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
    }
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn an_empty_table_has_one_row() {
    let dir = TempDir::new("aggregate-empty");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*), count(a), sum(a), total(a), avg(a), min(a), max(a) FROM empty",
            "SELECT count(*), sum(i), total(i), avg(i), min(t), max(t) FROM kinds WHERE id > 1000",
            "SELECT count(*), sum(a), min(b) FROM empty WHERE a = 1",
            "SELECT count(*) FROM empty LIMIT 0",
            "SELECT count(*) FROM empty LIMIT 1 OFFSET 1",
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
            "SELECT count(*) + 1, sum(i) * 2, -min(i), max(i) > 1 AND count(*) > 0 FROM kinds",
            "SELECT count(*) = 0 OR sum(i) IS NULL, NOT max(r) FROM kinds",
            "SELECT count(*) FROM kinds LIMIT 1 OFFSET 0",
            "SELECT count(*) FROM kinds LIMIT 0",
            "SELECT count(*) FROM kinds LIMIT 1 OFFSET 1",
        ],
    );
}

#[test]
fn a_bare_column_next_to_min_or_max() {
    let dir = TempDir::new("aggregate-bare");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT id, min(i) FROM kinds",
            "SELECT id, max(t) FROM kinds",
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
            "SELECT max(i) FROM kinds ORDER BY max(i)",
            "SELECT count(*) FROM kinds ORDER BY count(*) DESC",
        ],
    );
}

#[test]
fn the_names_of_the_result_columns() {
    let dir = TempDir::new("aggregate-names");
    let db = kinds_db(&dir);
    for sql in [
        "SELECT count(*) FROM kinds",
        "SELECT sum( i ) FROM kinds",
        "SELECT max(i) AS m FROM kinds",
        "SELECT count(*) + 1, MIN(r) FROM kinds",
    ] {
        same_names(&db, sql);
    }
}

#[test]
fn sums_of_reals_are_compensated() {
    let dir = TempDir::new("aggregate-reals");
    let db = dir.file("reals.db");
    reference::exec(
        &db,
        "CREATE TABLE reals(r REAL);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10)
         INSERT INTO reals SELECT 0.1 FROM n;",
    )
    .unwrap();
    same(&db, &["SELECT sum(r), avg(r), total(r) FROM reals"]);
}

#[test]
fn integer_overflow_and_the_real_functions() {
    let dir = TempDir::new("aggregate-overflow");
    let db = dir.file("big.db");
    reference::exec(
        &db,
        "CREATE TABLE big(a);
         INSERT INTO big VALUES (9223372036854775807), (9223372036854775807);",
    )
    .unwrap();
    same_error(&db, "SELECT sum(a) FROM big");
    same(&db, &["SELECT total(a), avg(a) FROM big"]);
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
