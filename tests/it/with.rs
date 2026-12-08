//! `WITH`, `VALUES` as a query, and the tables that a query makes (a subquery
//! in `FROM`, a common table and a view), compared with the reference program.

use crate::differential::{rsqlite_rows, same, same_error, same_names};
use crate::reference;
use crate::write::{check, Twins};

const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT);
    INSERT INTO t VALUES (1, 10, 'x'), (2, 20, 'y'), (3, 30, NULL), (4, 20, 'z');
    CREATE TABLE e(n INTEGER);
    CREATE TABLE w(v TEXT);
    INSERT INTO w VALUES ('table w');";

#[test]
fn a_common_table_is_read_as_a_table() {
    let twins = Twins::new("with-read", SETUP);
    same(
        &twins.ours,
        &[
            "WITH c AS (SELECT a, b FROM t WHERE a > 10) SELECT * FROM c ORDER BY a, b",
            "WITH c(x, y) AS (SELECT a, b FROM t) SELECT y, x FROM c ORDER BY x, y",
            "WITH c AS (SELECT a FROM t) SELECT c.a FROM c WHERE c.a = 20",
            "WITH c AS (SELECT a FROM t) SELECT count(*), sum(a), max(a) FROM c",
            "WITH c AS (SELECT a FROM t) SELECT a, count(*) FROM c GROUP BY a ORDER BY a",
            "WITH c AS (SELECT n FROM e) SELECT * FROM c",
            "WITH c AS (SELECT n FROM e) SELECT count(*) FROM c",
            "WITH c AS (SELECT NULL AS z, b FROM t) SELECT z IS NULL, b FROM c ORDER BY b",
            "WITH c AS (SELECT 1 AS k) SELECT * FROM t, c ORDER BY id",
            "WITH c AS (SELECT 20 AS k) SELECT t.id FROM t JOIN c ON t.a = c.k ORDER BY t.id",
            "WITH c AS (SELECT 20 AS k) SELECT t.id, c.k FROM t LEFT JOIN c ON t.a = c.k \
             ORDER BY t.id",
            "WITH c AS (SELECT a FROM t) SELECT x.a, y.a FROM c AS x, c AS y \
             WHERE x.a < y.a ORDER BY 1, 2",
            "WITH c AS (SELECT a FROM t), d AS (SELECT a * 2 AS a FROM c) \
             SELECT a FROM d ORDER BY a",
            "WITH c AS MATERIALIZED (SELECT a FROM t) SELECT a FROM c ORDER BY a",
            "WITH c AS NOT MATERIALIZED (SELECT a FROM t) SELECT a FROM c ORDER BY a",
            "WITH c AS (SELECT a FROM t) SELECT DISTINCT a FROM c ORDER BY a DESC LIMIT 2",
            "WITH c AS (SELECT 1) SELECT 2",
            // A common table that no query names does not run.
            "WITH c AS (SELECT * FROM nosuch) SELECT 2",
        ],
    );
    same_names(
        &twins.ours,
        "WITH c(x, y) AS (SELECT a, b FROM t) SELECT * FROM c",
    );
    same_names(
        &twins.ours,
        "WITH c AS (SELECT a + 1, b AS q FROM t) SELECT * FROM c",
    );
    check(&twins.ours);
}

#[test]
fn names_of_common_tables_hide_other_names() {
    let twins = Twins::new("with-scope", SETUP);
    same(
        &twins.ours,
        &[
            // A common table hides the table w, but not main.w.
            "WITH w AS (SELECT 'common w' AS v) SELECT v FROM w",
            "WITH w AS (SELECT 'common w' AS v) SELECT v FROM main.w",
            "WITH t AS (SELECT 5 AS a) SELECT a FROM t",
            // An inner WITH hides an outer one.
            "WITH c AS (SELECT 1 AS x) SELECT (WITH c AS (SELECT 2 AS x) SELECT x FROM c), x FROM c",
            "WITH c AS (SELECT 1 AS x) \
             SELECT * FROM (WITH c AS (SELECT 3 AS x) SELECT x FROM c), c",
            // A later common table can name an earlier one, and the query
            // of a common table can have its own WITH.
            "WITH c AS (SELECT 1 AS x), d AS (WITH c AS (SELECT 9 AS x) SELECT x FROM c) \
             SELECT c.x, d.x FROM c, d",
            "WITH c AS (SELECT 4 AS x) SELECT x FROM (SELECT x FROM c)",
            "WITH c AS (SELECT a FROM t) \
             SELECT id FROM t WHERE a IN (SELECT a FROM c WHERE a > 10) ORDER BY id",
            "WITH c AS (SELECT a FROM t) \
             SELECT id, EXISTS (SELECT 1 FROM c WHERE c.a > t.a) FROM t ORDER BY id",
            // A common table inside a correlated subquery sees the outer row.
            "SELECT id, (WITH c AS (SELECT t.a + 1 AS x) SELECT x FROM c) FROM t ORDER BY id",
            "SELECT id FROM t WHERE EXISTS \
             (WITH c AS (SELECT a FROM t AS u WHERE u.a = t.a AND u.id <> t.id) SELECT * FROM c) \
             ORDER BY id",
        ],
    );
    check(&twins.ours);
}

#[test]
fn the_errors_of_with() {
    let twins = Twins::new("with-errors", SETUP);
    for sql in [
        "WITH c AS (SELECT 1), c AS (SELECT 2) SELECT * FROM c",
        "WITH c(x, y) AS (SELECT 1) SELECT * FROM c",
        "WITH c(x) AS (SELECT 1, 2) SELECT * FROM c",
        "WITH c AS (SELECT * FROM d), d AS (SELECT * FROM c) SELECT * FROM c",
        "WITH c AS (SELECT * FROM c) SELECT * FROM c",
        "WITH c AS (SELECT 1 AS x) SELECT y FROM c",
        "WITH c AS (SELECT 1 AS x) SELECT d.x FROM c",
        "WITH c AS (SELECT 1 AS x) SELECT * FROM d",
        "SELECT (WITH c AS (SELECT 1) SELECT 2), * FROM c",
        "WITH c AS (SELECT 1)",
        "WITH c AS SELECT 1 SELECT 2",
        "WITH c AS (SELECT 1) SELECT * FROM c WHERE",
    ] {
        same_error(&twins.ours, sql);
    }
    // A schema name never names a common table. The message of rsqlite does
    // not have the schema name, so only the error is compared.
    for sql in [
        "WITH c AS (SELECT 1) SELECT * FROM main.c",
        "WITH c AS (SELECT 1) SELECT * FROM temp.c",
    ] {
        let error = rsqlite_rows(&twins.ours, sql).unwrap_err();
        assert!(error.starts_with("no such table"), "{sql}: {error}");
        assert!(reference::exec(&twins.ours, sql).is_err(), "{sql}");
    }
    check(&twins.ours);
}

#[test]
fn values_is_a_query() {
    let twins = Twins::new("with-values", SETUP);
    same(
        &twins.ours,
        &[
            "VALUES (1, 'a'), (2, NULL), (3, x'00')",
            "VALUES (1)",
            "VALUES (count(*))",
            "SELECT * FROM (VALUES (1, 2), (3, 4)) ORDER BY column2 DESC",
            "SELECT column1 FROM (VALUES (5), (6)) AS v WHERE v.column1 > 5",
            "SELECT id FROM t WHERE a IN (VALUES (10), (30)) ORDER BY id",
            "SELECT * FROM (SELECT 1 UNION VALUES (2), (3)) ORDER BY 1",
            "SELECT 1 EXCEPT VALUES (1), (2)",
            "VALUES (2), (1) UNION SELECT 3 ORDER BY 1",
            "VALUES (1) UNION ALL VALUES (1)",
            "WITH c(x) AS (VALUES (7), (8)) SELECT sum(x) FROM c",
            "WITH c AS (SELECT 1) VALUES (2)",
        ],
    );
    same_names(&twins.ours, "VALUES (1, 2)");
    same_names(&twins.ours, "SELECT * FROM (VALUES (1, 2))");
    for sql in [
        "VALUES (1), (2, 3)",
        "VALUES (1) ORDER BY 1",
        "VALUES (1), (2) LIMIT 1",
        "SELECT 1 UNION VALUES (2), (3) ORDER BY 1",
        "SELECT 1 UNION VALUES (2) ORDER BY 1 LIMIT 1 OFFSET 0 ORDER BY 1",
        "SELECT * FROM (VALUES (1)) WHERE column2 = 1",
        "VALUES",
    ] {
        same_error(&twins.ours, sql);
    }
    check(&twins.ours);
}

#[test]
fn derived_tables_have_no_rowid() {
    let twins = Twins::new("with-rowid", SETUP);
    same(
        &twins.ours,
        &[
            "SELECT rowid, a FROM t, (SELECT 1) ORDER BY 1",
            "WITH c AS (SELECT 1) SELECT t.rowid FROM t, c ORDER BY 1",
            "SELECT (SELECT rowid FROM (SELECT 2)) FROM t ORDER BY 1",
            "SELECT x.rowid FROM (SELECT id AS rowid FROM t) AS x ORDER BY 1",
        ],
    );
    for sql in [
        "SELECT rowid FROM (SELECT 1)",
        "SELECT x.rowid FROM (SELECT 1) AS x",
        "WITH c AS (SELECT a FROM t) SELECT rowid FROM c",
        "WITH c AS (SELECT a FROM t) SELECT oid FROM c, c AS d",
        "SELECT rowid FROM t, t AS u, (SELECT 1)",
    ] {
        same_error(&twins.ours, sql);
    }
    check(&twins.ours);
}

#[test]
fn derived_columns_keep_the_affinity_of_their_source() {
    let twins = Twins::new("with-affinity", SETUP);
    same(
        &twins.ours,
        &[
            // An INTEGER column compares as a number with '20'.
            "SELECT a FROM (SELECT a FROM t) WHERE a = '20' ORDER BY a",
            "WITH c AS (SELECT a FROM t) SELECT a FROM c WHERE a = '20'",
            "WITH c AS (SELECT a FROM t) SELECT a FROM c WHERE '30' = a",
            "WITH c AS (SELECT b FROM t) SELECT b FROM c WHERE b = 'x'",
            // An expression has no affinity.
            "SELECT x FROM (SELECT a + 0 AS x FROM t) WHERE x = '20'",
            "SELECT x FROM (SELECT '20' AS x) WHERE x = 20",
            // A compound: the first part that has an affinity wins, and it
            // becomes none when another part can give the other kind.
            "SELECT a FROM (SELECT a FROM t UNION SELECT a FROM t) WHERE a = '10'",
            "SELECT a FROM (SELECT a FROM t UNION SELECT 'q') WHERE a = '10'",
            "SELECT a FROM (SELECT a FROM t UNION SELECT 5) WHERE a = '10'",
            "SELECT a FROM (SELECT NULL AS a UNION SELECT a FROM t) WHERE a = '30'",
            "SELECT a FROM (SELECT 1 AS a UNION SELECT a FROM t) WHERE a = '30'",
            "SELECT b FROM (SELECT b FROM t UNION SELECT 5) WHERE b = 5",
            "SELECT b FROM (SELECT b FROM t UNION SELECT 'k') WHERE b = 'k'",
            "SELECT b FROM (SELECT b FROM t UNION SELECT x'00') WHERE b = 'x'",
            "SELECT b FROM (SELECT b FROM t UNION SELECT CAST(a AS TEXT) FROM t) \
             WHERE b = 'y'",
            "SELECT b FROM (SELECT b FROM t UNION SELECT a || '' FROM t) WHERE b = '20'",
            "SELECT b FROM (SELECT b FROM t UNION SELECT max(a) FROM t) WHERE b = 30",
            "SELECT b FROM (SELECT b FROM t UNION \
             SELECT CASE WHEN a > 0 THEN 'p' ELSE NULL END FROM t) WHERE b = 'p'",
            "SELECT b FROM (SELECT b FROM t UNION SELECT (SELECT a FROM t)) WHERE b = 10",
            "SELECT typeof(a), a FROM (SELECT a FROM t UNION ALL SELECT '7') ORDER BY 2",
            // IN with a derived column uses its affinity.
            "SELECT id FROM t WHERE a IN (SELECT a FROM (SELECT a FROM t) WHERE a = '20') \
             ORDER BY id",
            "SELECT '20' IN (SELECT a FROM (SELECT a FROM t))",
        ],
    );
    check(&twins.ours);
}

#[test]
fn views_and_insert_take_with_and_compounds() {
    let twins = Twins::new("with-view", SETUP);
    assert!(twins.step("CREATE VIEW v AS WITH c AS (SELECT a FROM t) SELECT a FROM c WHERE a > 10"));
    assert!(twins.step("CREATE VIEW u AS SELECT a FROM t UNION SELECT 99"));
    assert!(twins.step("CREATE VIEW vals AS VALUES (1, 'one'), (2, 'two')"));
    same(
        &twins.ours,
        &[
            "SELECT * FROM v ORDER BY a",
            "SELECT * FROM u ORDER BY a",
            "SELECT * FROM vals ORDER BY column1",
            "SELECT a FROM v WHERE a = '30'",
            // The query of a view does not see the common tables of the query
            // that reads the view.
            "WITH t AS (SELECT 1000 AS a) SELECT a FROM v ORDER BY a",
            "WITH v AS (SELECT 7 AS a) SELECT a FROM v",
            "WITH c AS (SELECT a FROM v) SELECT count(*) FROM c",
        ],
    );
    assert!(twins.step("INSERT INTO e WITH c AS (SELECT a FROM t) SELECT a FROM c WHERE a > 15"));
    assert!(twins.step("INSERT INTO e SELECT 1 UNION SELECT 2"));
    assert!(twins.step("INSERT INTO e VALUES (3), (4)"));
    assert!(twins.step("INSERT INTO e SELECT * FROM (VALUES (5), (6))"));
    twins.compare(&["e"]);
    same(&twins.ours, &["SELECT n FROM e ORDER BY n"]);
    same_error(
        &twins.ours,
        "CREATE VIEW bad AS WITH c AS (SELECT 1), c AS (SELECT 2) SELECT * FROM c",
    );
    check(&twins.ours);
}
