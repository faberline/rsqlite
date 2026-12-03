//! Scalar subqueries and `EXISTS`, compared with the reference program.
//!
//! Each test runs its queries in rsqlite and in the reference program on the
//! same file, and the results must be equal. A subquery here is uncorrelated.

use crate::differential::{rsqlite_rows, same, same_error, same_names};
use crate::write::{check, Twins};

const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT);
    INSERT INTO t VALUES (1, 10, 'x'), (2, 20, 'y'), (3, 30, NULL), (4, 20, 'z');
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
fn no_row_gives_null_and_two_rows_use_the_first() {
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
fn the_column_name_is_the_sql_text() {
    let twins = Twins::new("subquery-names", SETUP);
    same_names(&twins.ours, "SELECT (SELECT max(a) FROM t) FROM t");
    same_names(
        &twins.ours,
        "SELECT EXISTS (SELECT 1) AS yes, (SELECT 1) FROM t",
    );
    check(&twins.ours);
}

#[test]
fn a_scalar_subquery_with_two_columns_is_an_error() {
    let twins = Twins::new("subquery-two-columns", SETUP);
    same_error(&twins.ours, "SELECT (SELECT 1, 2)");
    same_error(&twins.ours, "SELECT (SELECT * FROM t)");
    same_error(&twins.ours, "SELECT id FROM t WHERE (SELECT a, b FROM t)");
    same_error(&twins.ours, "SELECT abs((SELECT a, b FROM t))");
    // A comparison operand with two columns is a row value, and the
    // reference program says so.
    same_error(
        &twins.ours,
        "SELECT id FROM t WHERE a = (SELECT a, b FROM t)",
    );
    same_error(&twins.ours, "SELECT (SELECT 1, 2) = 1");
    check(&twins.ours);
}

#[test]
fn a_correlated_subquery_is_unsupported() {
    let twins = Twins::new("subquery-correlated", SETUP);
    let error = rsqlite_rows(
        &twins.ours,
        "SELECT (SELECT max(n) FROM e WHERE n = t.a) FROM t",
    )
    .unwrap_err();
    assert_eq!(error, "unsupported: a correlated subquery");
    let error = rsqlite_rows(
        &twins.ours,
        "SELECT id FROM t WHERE EXISTS (SELECT 1 FROM e WHERE n = a)",
    )
    .unwrap_err();
    assert_eq!(error, "unsupported: a correlated subquery");
    // A name that no query has is the plain error, not a correlated subquery.
    same_error(&twins.ours, "SELECT (SELECT zzz FROM e)");
    check(&twins.ours);
}

#[test]
fn a_compound_select_in_a_subquery_is_unsupported() {
    let twins = Twins::new("subquery-compound", SETUP);
    let error = rsqlite_rows(&twins.ours, "SELECT (SELECT 1 UNION SELECT 2)").unwrap_err();
    assert!(error.starts_with("unsupported"), "{error}");
    check(&twins.ours);
}

#[test]
fn a_subquery_where_it_is_not_supported() {
    let twins = Twins::new("subquery-unsupported", SETUP);
    for sql in [
        "INSERT INTO e VALUES ((SELECT 1))",
        "UPDATE t SET a = (SELECT 1)",
        "DELETE FROM t WHERE a = (SELECT 1)",
    ] {
        let error = crate::write::run(&twins.ours, sql).unwrap_err().to_string();
        assert!(error.starts_with("unsupported"), "{sql}: {error}");
    }
    same(&twins.ours, &["SELECT count(*) FROM t"]);
    check(&twins.ours);
}

#[test]
fn a_subquery_in_insert_select() {
    let twins = Twins::new("subquery-insert-select", SETUP);
    assert!(twins.step("INSERT INTO e SELECT (SELECT max(a) FROM t)"));
    assert!(twins.step("INSERT INTO e SELECT a FROM t WHERE EXISTS (SELECT 1 FROM t WHERE a > 25)"));
    twins.compare(&["e"]);
    check(&twins.ours);
}

#[test]
fn in_and_not_in_a_subquery() {
    let twins = Twins::new("subquery-in", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT id FROM t WHERE a IN (SELECT a FROM t WHERE id > 2) ORDER BY id",
            "SELECT id FROM t WHERE a NOT IN (SELECT a FROM t WHERE id > 2) ORDER BY id",
            "SELECT id FROM t WHERE a IN (SELECT a FROM t WHERE a > 100) ORDER BY id",
            "SELECT id FROM t WHERE a NOT IN (SELECT a FROM t WHERE a > 100) ORDER BY id",
            "SELECT id, a IN (SELECT a FROM t WHERE id > 2) FROM t ORDER BY id",
            "SELECT 10 IN (SELECT a FROM t), 1 IN (SELECT a FROM t), 10 NOT IN (SELECT a FROM t)",
            "SELECT id FROM t WHERE a IN (SELECT a FROM t WHERE id IN (SELECT id FROM t WHERE b IS NULL)) ORDER BY id",
            "SELECT CASE WHEN 20 IN (SELECT a FROM t) THEN 'in' ELSE 'out' END",
            "SELECT count(*) FROM t WHERE id IN (SELECT id FROM t) GROUP BY a IN (SELECT 20)",
            "SELECT abs(2 IN (SELECT 2))",
            "SELECT (SELECT max(a) FROM t) IN (SELECT a FROM t)",
        ],
    );
    check(&twins.ours);
}

#[test]
fn in_a_subquery_with_null() {
    let twins = Twins::new("subquery-in-null", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT 'x' IN (SELECT b FROM t), 'q' IN (SELECT b FROM t)",
            "SELECT 'x' NOT IN (SELECT b FROM t), 'q' NOT IN (SELECT b FROM t)",
            "SELECT NULL IN (SELECT a FROM t), NULL NOT IN (SELECT a FROM t)",
            "SELECT NULL IN (SELECT n FROM e), NULL NOT IN (SELECT n FROM e)",
            "SELECT 1 IN (SELECT n FROM e), 1 NOT IN (SELECT n FROM e)",
            "SELECT id FROM t WHERE b NOT IN (SELECT b FROM t WHERE id < 3) ORDER BY id",
            "SELECT id FROM t WHERE b IN (SELECT b FROM t WHERE id < 3) ORDER BY id",
        ],
    );
    check(&twins.ours);
}

#[test]
fn in_a_subquery_with_order_by_and_limit() {
    let twins = Twins::new("subquery-in-limit", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT id FROM t WHERE a IN (SELECT a FROM t ORDER BY a DESC LIMIT 1) ORDER BY id",
            "SELECT id FROM t WHERE a IN (SELECT a FROM t ORDER BY id LIMIT 2 OFFSET 1) ORDER BY id",
            "SELECT id FROM t WHERE a NOT IN (SELECT a FROM t ORDER BY a LIMIT 1) ORDER BY id",
            "SELECT id FROM t WHERE id IN (SELECT DISTINCT a / 10 FROM t) ORDER BY id",
        ],
    );
    check(&twins.ours);
}

#[test]
fn in_a_subquery_with_two_columns_is_an_error() {
    let twins = Twins::new("subquery-in-two-columns", SETUP);
    same_error(&twins.ours, "SELECT 1 IN (SELECT a, b FROM t)");
    same_error(&twins.ours, "SELECT id FROM t WHERE a IN (SELECT * FROM t)");
    same_error(&twins.ours, "SELECT 1 NOT IN (SELECT 1, 2)");
    check(&twins.ours);
}

#[test]
fn in_a_correlated_subquery_is_unsupported() {
    let twins = Twins::new("subquery-in-correlated", SETUP);
    let error = rsqlite_rows(
        &twins.ours,
        "SELECT id FROM t WHERE a IN (SELECT n FROM e WHERE n = a)",
    )
    .unwrap_err();
    assert_eq!(error, "unsupported: a correlated subquery");
    same_error(&twins.ours, "SELECT 1 IN (SELECT zzz FROM e)");
    check(&twins.ours);
}

#[test]
fn in_a_subquery_in_insert_select() {
    let twins = Twins::new("subquery-in-insert-select", SETUP);
    assert!(twins.step("INSERT INTO e SELECT a FROM t WHERE a IN (SELECT a FROM t WHERE id > 2)"));
    twins.compare(&["e"]);
    check(&twins.ours);
}
