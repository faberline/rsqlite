//! Scalar subqueries `(SELECT ...)` and `[NOT] EXISTS (SELECT ...)`, compared
//! with the reference program. Only uncorrelated subqueries work here.

use crate::differential::{rsqlite_rows, same, same_error, same_names};
use crate::write::{check, run, Twins};

const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT); \
     INSERT INTO t VALUES (1, 10, 'x'), (2, 20, 'y'), (3, 30, NULL), (4, 20, 'z'); \
     CREATE TABLE e(n INTEGER);";

#[test]
fn scalar_in_each_position() {
    let twins = Twins::new("subquery-positions", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT id, (SELECT max(a) FROM t) FROM t ORDER BY id",
            "SELECT id FROM t WHERE a = (SELECT min(a) FROM t WHERE a > 10) ORDER BY id",
            "SELECT id FROM t WHERE a > (SELECT avg(a) FROM t) ORDER BY id",
            "SELECT id FROM t ORDER BY (SELECT 5) - id",
            "SELECT id FROM t ORDER BY (SELECT 2), id DESC",
            "SELECT count(*) FROM t GROUP BY (SELECT 1)",
            "SELECT t.id, u.id FROM t JOIN t u ON u.a = (SELECT max(a) FROM t) ORDER BY t.id, u.id",
            "SELECT CASE WHEN (SELECT count(*) FROM t) > 3 THEN 'many' ELSE 'few' END",
            "SELECT abs((SELECT -5))",
            "SELECT sum((SELECT 2)) FROM t",
            "SELECT (SELECT (SELECT max(a) FROM t) + 1)",
            "SELECT id FROM t WHERE a = (SELECT max(a) FROM t WHERE a < (SELECT max(a) FROM t)) ORDER BY id",
            "SELECT (SELECT 7), (SELECT 'k'), (SELECT NULL), (SELECT 1.5), (SELECT x'ff')",
        ],
    );
    check(&twins.ours);
}

#[test]
fn no_row_gives_null_and_the_first_row_is_used() {
    let twins = Twins::new("subquery-rows", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT (SELECT n FROM e)",
            "SELECT (SELECT a FROM t WHERE id > 100)",
            "SELECT (SELECT a FROM t ORDER BY id)",
            "SELECT (SELECT a FROM t ORDER BY id DESC)",
            "SELECT (SELECT b FROM t ORDER BY a DESC, id LIMIT 1)",
            "SELECT (SELECT a FROM t ORDER BY id LIMIT 1 OFFSET 2)",
        ],
    );
    check(&twins.ours);
}

#[test]
fn exists_and_not_exists() {
    let twins = Twins::new("subquery-exists", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT EXISTS (SELECT 1 FROM t)",
            "SELECT EXISTS (SELECT 1 FROM e)",
            "SELECT NOT EXISTS (SELECT 1 FROM e)",
            "SELECT NOT EXISTS (SELECT 1 FROM t)",
            "SELECT EXISTS (SELECT NULL)",
            "SELECT EXISTS (SELECT a, b FROM t)",
            "SELECT id FROM t WHERE EXISTS (SELECT 1 FROM t WHERE a > 25) ORDER BY id",
            "SELECT id FROM t WHERE NOT EXISTS (SELECT 1 FROM e) AND id < 3 ORDER BY id",
            "SELECT EXISTS (SELECT 1 FROM t WHERE a = 20) + EXISTS (SELECT 1 FROM e)",
        ],
    );
    check(&twins.ours);
}

#[test]
fn a_subquery_with_order_by_and_limit() {
    let twins = Twins::new("subquery-order-limit", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT id, (SELECT b FROM t ORDER BY a DESC, id LIMIT 2) FROM t ORDER BY id",
            "SELECT id FROM t WHERE id IN (1, 2) AND EXISTS (SELECT 1 FROM t ORDER BY id LIMIT 1) ORDER BY id",
        ],
    );
    check(&twins.ours);
}

#[test]
fn the_column_names_are_the_sql_text() {
    let twins = Twins::new("subquery-names", SETUP);
    same_names(&twins.ours, "SELECT (SELECT max(a) FROM t) FROM t");
    same_names(
        &twins.ours,
        "SELECT EXISTS (SELECT 1) AS yes, (SELECT 1) FROM t",
    );
}

#[test]
fn a_scalar_subquery_with_two_columns_is_an_error() {
    let twins = Twins::new("subquery-columns", SETUP);
    same_error(&twins.ours, "SELECT (SELECT 1, 2)");
    same_error(&twins.ours, "SELECT (SELECT * FROM t)");
    same_error(
        &twins.ours,
        "SELECT id FROM t WHERE a = (SELECT a, b FROM t)",
    );
}

#[test]
fn a_correlated_subquery_is_unsupported() {
    let twins = Twins::new("subquery-correlated", SETUP);
    assert_eq!(
        rsqlite_rows(
            &twins.ours,
            "SELECT (SELECT max(n) FROM e WHERE n = t.a) FROM t"
        )
        .unwrap_err(),
        "unsupported: a correlated subquery"
    );
    assert_eq!(
        rsqlite_rows(
            &twins.ours,
            "SELECT id FROM t WHERE EXISTS (SELECT 1 FROM e WHERE n = a)"
        )
        .unwrap_err(),
        "unsupported: a correlated subquery"
    );
    // A name that no query has is the plain error, as in the reference.
    same_error(&twins.ours, "SELECT (SELECT zzz FROM e)");
}

#[test]
fn a_subquery_where_it_is_not_run_is_unsupported() {
    let twins = Twins::new("subquery-dml", SETUP);
    for sql in [
        "INSERT INTO e VALUES ((SELECT 1))",
        "UPDATE t SET a = (SELECT 1)",
        "DELETE FROM t WHERE a = (SELECT 1)",
    ] {
        let error = run(&twins.ours, sql).unwrap_err().to_string();
        assert!(error.starts_with("unsupported"), "{sql}: {error}");
    }
    same(&twins.ours, &["SELECT count(*) FROM t"]);
    check(&twins.ours);
}
