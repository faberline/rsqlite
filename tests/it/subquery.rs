//! Scalar subqueries and `EXISTS`, compared with the reference program.
//!
//! Each test runs its queries in rsqlite and in the reference program on the
//! same file, and the results must be equal. The file `subquery_correlated.rs` has more
//! correlated subqueries.

use crate::differential::{same, same_error, same_names};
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
fn a_correlated_subquery_over_an_empty_table() {
    let twins = Twins::new("subquery-correlated", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT id, (SELECT max(n) FROM e WHERE n = t.a) FROM t",
            "SELECT id FROM t WHERE EXISTS (SELECT 1 FROM e WHERE n = a)",
            "SELECT id FROM t WHERE NOT EXISTS (SELECT 1 FROM e WHERE n = a)",
        ],
    );
    // A name that no query has is the plain error.
    same_error(&twins.ours, "SELECT (SELECT zzz FROM e)");
    check(&twins.ours);
}

#[test]
fn a_compound_select_in_a_subquery() {
    let twins = Twins::new("subquery-compound", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT (SELECT 1 UNION SELECT 2)",
            "SELECT (SELECT a FROM t UNION SELECT 5 ORDER BY 1 DESC)",
            "SELECT id FROM t WHERE a IN (SELECT 10 UNION ALL SELECT 30) ORDER BY id",
            "SELECT id FROM t WHERE a NOT IN (VALUES (10), (NULL)) ORDER BY id",
            "SELECT id FROM t WHERE EXISTS (SELECT 1 EXCEPT SELECT 1) ORDER BY id",
            "SELECT * FROM (SELECT b FROM t UNION SELECT 'w') ORDER BY 1",
            "SELECT x FROM (SELECT a AS x FROM t INTERSECT SELECT 20) AS s",
            "SELECT id, (SELECT b UNION SELECT 'q' ORDER BY 1 LIMIT 1) FROM t ORDER BY id",
            "SELECT id FROM t WHERE a IN (SELECT a + 0 FROM t AS u WHERE u.id = t.id \
             UNION SELECT 30) ORDER BY id",
        ],
    );
    same_error(&twins.ours, "SELECT (SELECT 1, 2 UNION SELECT 3, 4)");
    same_error(&twins.ours, "SELECT 1 IN (SELECT 1 UNION SELECT 2, 3)");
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
fn in_a_correlated_subquery() {
    let twins = Twins::new("subquery-in-correlated", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT id FROM t WHERE a IN (SELECT n FROM e WHERE n = a)",
            "SELECT id FROM t WHERE a NOT IN (SELECT n FROM e WHERE n = a)",
            "SELECT id, a IN (SELECT a), b IN (SELECT b) FROM t",
        ],
    );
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

#[test]
fn a_subquery_in_from() {
    let twins = Twins::new("subquery-from", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT a FROM (SELECT a FROM t) s ORDER BY a",
            "SELECT a FROM (SELECT a FROM t) AS s ORDER BY a",
            "SELECT a FROM (SELECT a FROM t) ORDER BY a",
            "SELECT * FROM (SELECT id, a FROM t) ORDER BY id",
            "SELECT s.id, s.a FROM (SELECT id, a FROM t) s ORDER BY s.id",
            "SELECT c FROM (SELECT a AS c FROM t) s ORDER BY c",
            "SELECT s.c, s.d FROM (SELECT id AS c, b AS d FROM t WHERE id < 3) s ORDER BY s.c",
            "SELECT a FROM (SELECT a FROM t ORDER BY a DESC LIMIT 2) s ORDER BY a",
            "SELECT a FROM (SELECT a FROM t ORDER BY id LIMIT 2 OFFSET 1) s ORDER BY a",
            "SELECT m FROM (SELECT max(a) AS m FROM t)",
            "SELECT count(*) FROM (SELECT a FROM t WHERE a > 15)",
            "SELECT m FROM (SELECT a, max(id) AS m FROM t GROUP BY a) ORDER BY m",
            "SELECT n FROM (SELECT n FROM e)",
        ],
    );
    same(
        &twins.ours,
        &[
            "SELECT a FROM (SELECT a FROM (SELECT a FROM t WHERE a > 10) WHERE a < 30) ORDER BY a",
            "SELECT count(*) FROM (SELECT a FROM (SELECT a FROM t))",
            "SELECT id, v FROM (SELECT id, a + 1 AS v FROM t) WHERE v > 20 ORDER BY id",
            "SELECT id FROM t WHERE a IN (SELECT 20) ORDER BY id",
            "SELECT (SELECT max(m) FROM (SELECT a AS m FROM t))",
        ],
    );
    check(&twins.ours);
}

#[test]
fn a_subquery_in_from_in_a_join() {
    let twins = Twins::new("subquery-from-join", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT t.id, s.m FROM t JOIN (SELECT max(a) AS m FROM t) s ON t.a = s.m ORDER BY t.id",
            "SELECT t.id, s.m FROM t LEFT JOIN (SELECT max(a) AS m FROM t WHERE a > 100) s ON t.a = s.m ORDER BY t.id",
            "SELECT x.id, y.id FROM (SELECT id, a FROM t) x JOIN (SELECT id, a FROM t) y ON x.a = y.a AND x.id < y.id ORDER BY x.id, y.id",
            "SELECT t.id, s.n FROM t JOIN (SELECT n FROM e) s ON 1 ORDER BY t.id",
            "SELECT t.id, s.c FROM t, (SELECT 5 AS c) s ORDER BY t.id",
            "SELECT t.id FROM t JOIN (SELECT id FROM t WHERE a = 20) s ON s.id = t.id ORDER BY t.id",
        ],
    );
    check(&twins.ours);
}

#[test]
fn the_column_names_of_a_subquery_in_from() {
    let twins = Twins::new("subquery-from-names", SETUP);
    same_names(&twins.ours, "SELECT * FROM (SELECT id AS x, a AS y FROM t)");
    same_names(
        &twins.ours,
        "SELECT s.x, y AS z FROM (SELECT id AS x, a AS y FROM t) s",
    );
    check(&twins.ours);
}

#[test]
fn a_wrong_name_over_a_subquery_in_from_is_an_error() {
    let twins = Twins::new("subquery-from-errors", SETUP);
    same_error(&twins.ours, "SELECT x FROM (SELECT a FROM t) s");
    same_error(&twins.ours, "SELECT s.zzz FROM (SELECT a FROM t) s");
    same_error(&twins.ours, "SELECT t.a FROM (SELECT a FROM t) s");
    same_error(&twins.ours, "SELECT a FROM (SELECT zzz FROM t)");
    same_error(&twins.ours, "SELECT a FROM (SELECT a FROM nosuch)");
    check(&twins.ours);
}

#[test]
fn a_correlated_subquery_in_from_of_a_subquery() {
    let twins = Twins::new("subquery-from-correlated", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT id FROM t WHERE EXISTS (SELECT 1 FROM (SELECT n FROM e WHERE n = a) s)",
            "SELECT id, (SELECT x FROM (SELECT t.a AS x) s) FROM t",
        ],
    );
    check(&twins.ours);
}

#[test]
fn a_subquery_in_from_in_insert_select() {
    let twins = Twins::new("subquery-from-insert-select", SETUP);
    assert!(twins.step("INSERT INTO e SELECT a FROM (SELECT a FROM t WHERE id > 2)"));
    twins.compare(&["e"]);
    check(&twins.ours);
}
