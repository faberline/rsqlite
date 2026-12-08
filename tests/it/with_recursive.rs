//! `WITH RECURSIVE`: a common table whose compound reads the table itself,
//! compared with the reference program.

use crate::differential::{same, same_error, same_names};
use crate::write::{check, Twins};

const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT);
    INSERT INTO t VALUES (1, 10, 'x'), (2, 20, 'y'), (3, 30, NULL), (4, 20, 'z');
    CREATE TABLE e(n INTEGER);
    CREATE TABLE tree(id INTEGER PRIMARY KEY, parent INTEGER, name TEXT);
    INSERT INTO tree VALUES (1, NULL, 'root'), (2, 1, 'a'), (3, 1, 'b'),
        (4, 2, 'a1'), (5, 2, 'a2'), (6, 3, 'b1'), (7, 6, 'b1x');
    CREATE TABLE edge(x INTEGER, y INTEGER);
    INSERT INTO edge VALUES (1, 2), (2, 3), (3, 1), (3, 4), (4, NULL);";

#[test]
fn a_recursive_table_counts() {
    let twins = Twins::new("rec-count", SETUP);
    same(
        &twins.ours,
        &[
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 5) \
             SELECT * FROM c",
            "WITH c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 5) \
             SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 4) \
             SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 4 OFFSET 2) \
             SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 0) \
             SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3 \
             LIMIT -1) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3 \
             LIMIT 10 OFFSET -2) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3 \
             LIMIT 10 OFFSET 5) SELECT * FROM c",
            "WITH RECURSIVE c(n, f) AS (SELECT 1, 1 UNION ALL \
             SELECT n + 1, f * (n + 1) FROM c WHERE n < 10) SELECT n, f FROM c",
            "WITH RECURSIVE c(a, b) AS (SELECT 0, 1 UNION ALL SELECT b, a + b FROM c \
             WHERE b < 100) SELECT a FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 10) \
             SELECT sum(n), count(*), max(n) FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 6) \
             SELECT n FROM c WHERE n % 2 = 0 ORDER BY n DESC",
            // No column list: the names of the first select.
            "WITH RECURSIVE c AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM c WHERE n < 3) \
             SELECT n FROM c",
            // The setup gives no row, so no step runs.
            "WITH RECURSIVE c(n) AS (SELECT n FROM e UNION ALL SELECT n + 1 FROM c) \
             SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT a FROM t UNION ALL SELECT n + 1 FROM c \
             WHERE n < 22) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (VALUES (1), (5) UNION ALL SELECT n + 1 FROM c \
             WHERE n % 5 <> 3) SELECT * FROM c",
            // Two selects make the setup.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION SELECT 1 UNION ALL SELECT n + 1 FROM c \
             WHERE n < 3) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT 10 UNION ALL SELECT n + 1 FROM c \
             WHERE n % 10 < 2) SELECT * FROM c",
            // NULL in a row of the queue.
            "WITH RECURSIVE c(n, m) AS (SELECT 1, NULL UNION ALL SELECT n + 1, m FROM c \
             WHERE n < 3) SELECT n, m IS NULL FROM c",
            "WITH RECURSIVE c(n) AS (SELECT NULL UNION ALL SELECT n + 1 FROM c LIMIT 3) \
             SELECT n IS NULL FROM c",
        ],
    );
    same_names(
        &twins.ours,
        "WITH RECURSIVE c(n) AS (SELECT 1 AS x UNION ALL SELECT n + 1 FROM c WHERE n < 2) \
         SELECT * FROM c",
    );
    same_names(
        &twins.ours,
        "WITH RECURSIVE c AS (SELECT 1 AS x, 2 UNION ALL SELECT x + 1, 3 FROM c WHERE x < 2) \
         SELECT * FROM c",
    );
    check(&twins.ours);
}

#[test]
fn union_drops_rows_that_were_in_the_queue() {
    let twins = Twins::new("rec-union", SETUP);
    same(
        &twins.ours,
        &[
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION SELECT n % 3 + 1 FROM c) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n % 3 + 1 FROM c LIMIT 7) \
             SELECT * FROM c",
            // A cycle in a graph stops with UNION.
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION SELECT y FROM edge, r WHERE x = n) \
             SELECT n FROM r",
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION SELECT y FROM edge JOIN r ON x = n) \
             SELECT quote(n) FROM r",
            // NULL equals NULL here.
            "WITH RECURSIVE c(n, m) AS (SELECT 1, NULL UNION SELECT n % 2 + 1, NULL FROM c) \
             SELECT n, m FROM c",
            // A row of the setup is in the queue before.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT 2 UNION SELECT n + 1 FROM c \
             WHERE n < 4) SELECT * FROM c",
            // An integer and an equal real are one row.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION SELECT 1.0 FROM c) SELECT typeof(n) FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1.5 UNION SELECT n * 2 FROM c WHERE n < 10) \
             SELECT n FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 'a' UNION SELECT n || 'a' FROM c \
             WHERE length(n) < 3 UNION SELECT 'a' FROM c) SELECT n FROM c",
            // DISTINCT in a recursive select.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT DISTINCT n + 1 FROM c, t \
             WHERE n < 3) SELECT * FROM c",
        ],
    );
    check(&twins.ours);
}

#[test]
fn order_by_makes_a_priority_queue() {
    let twins = Twins::new("rec-order", SETUP);
    same(
        &twins.ours,
        &[
            // Depth first: the deepest row goes first.
            "WITH RECURSIVE r(id, name, depth) AS (SELECT id, name, 0 FROM tree \
             WHERE parent IS NULL UNION ALL SELECT tree.id, tree.name, depth + 1 \
             FROM tree JOIN r ON tree.parent = r.id ORDER BY 3 DESC) SELECT name, depth FROM r",
            // Breadth first, and rows with equal keys in the order of the queue.
            "WITH RECURSIVE r(id, name, depth) AS (SELECT id, name, 0 FROM tree \
             WHERE parent IS NULL UNION ALL SELECT tree.id, tree.name, depth + 1 \
             FROM tree JOIN r ON tree.parent = r.id ORDER BY 3) SELECT name, depth FROM r",
            "WITH RECURSIVE r(id, path) AS (SELECT id, name FROM tree WHERE parent IS NULL \
             UNION ALL SELECT tree.id, path || '/' || tree.name FROM tree, r \
             WHERE tree.parent = r.id ORDER BY 2) SELECT path FROM r",
            "WITH RECURSIVE r(id, path) AS (SELECT id, name FROM tree WHERE parent IS NULL \
             UNION ALL SELECT tree.id, path || '/' || tree.name FROM tree, r \
             WHERE tree.parent = r.id ORDER BY 2 DESC) SELECT path FROM r",
            "WITH RECURSIVE c(n) AS (SELECT 5 UNION ALL SELECT 1 UNION ALL SELECT 3 \
             UNION ALL SELECT n - 1 FROM c WHERE n > 3 ORDER BY 1) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 5 UNION ALL SELECT 1 UNION ALL SELECT 3 \
             UNION ALL SELECT n - 1 FROM c WHERE n > 3 ORDER BY 1 LIMIT 3) SELECT * FROM c",
            // A name in ORDER BY: a bare column of a select.
            "WITH RECURSIVE c(k, v) AS (SELECT 1, 'a' UNION ALL SELECT 2, 'c' UNION ALL SELECT k + 2, v FROM c \
             WHERE k < 5 ORDER BY v DESC) SELECT * FROM c",
            "WITH RECURSIVE c(k) AS (SELECT 2 AS k UNION ALL SELECT k - 1 FROM c WHERE k > 0 \
             ORDER BY k) SELECT * FROM c",
            // NULL sorts first.
            "WITH RECURSIVE c(n) AS (SELECT 2 UNION ALL SELECT NULL UNION ALL \
             SELECT n - 1 FROM c WHERE n > 0 ORDER BY 1) SELECT quote(n) FROM c",
        ],
    );
    check(&twins.ours);
}

#[test]
fn recursive_selects_join_and_nest() {
    let twins = Twins::new("rec-forms", SETUP);
    same(
        &twins.ours,
        &[
            // Two recursive selects run for each row, in their order.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n * 2 FROM c WHERE n < 8 \
             UNION ALL SELECT n * 3 FROM c WHERE n < 8) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION SELECT n * 2 FROM c WHERE n < 20 \
             UNION SELECT n + 3 FROM c WHERE n < 20) SELECT * FROM c",
            "WITH RECURSIVE r(id) AS (SELECT 1 UNION ALL SELECT tree.id FROM r \
             LEFT JOIN tree ON tree.parent = r.id WHERE tree.id IS NOT NULL) SELECT * FROM r",
            "WITH RECURSIVE r(id) AS (SELECT 1 UNION ALL SELECT tree.id FROM tree \
             RIGHT JOIN r ON tree.parent = r.id WHERE tree.id IS NOT NULL) SELECT * FROM r",
            "WITH RECURSIVE r(id) AS (SELECT 1 UNION ALL SELECT s.id FROM r \
             JOIN (SELECT id, parent FROM tree) AS s ON s.parent = r.id) SELECT * FROM r",
            // A subquery that reads another table, and one that uses the row.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT (SELECT c.n + 1) FROM c \
             WHERE n < 4) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c \
             WHERE EXISTS (SELECT 1 FROM tree WHERE tree.id = c.n + 1)) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c \
             WHERE n < (SELECT max(a) FROM t) / 5) SELECT * FROM c",
            // An inner WITH hides the recursive table.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3) \
             SELECT * FROM (WITH c(n) AS (SELECT 9) SELECT n FROM c)",
            // A recursive table that reads another one.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3), \
             d(m) AS (SELECT n FROM c UNION ALL SELECT m * 10 FROM d WHERE m < 100) \
             SELECT * FROM d",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3) \
             SELECT x.n, y.n FROM c AS x, c AS y ORDER BY 1, 2",
            "SELECT * FROM (WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c \
             WHERE n < 3) SELECT n FROM c)",
            "SELECT n FROM t, (WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c \
             WHERE n < 2) SELECT n FROM c) WHERE id = 1",
            "SELECT a FROM t WHERE a IN (WITH RECURSIVE c(n) AS (SELECT 10 UNION ALL \
             SELECT n + 10 FROM c WHERE n < 20) SELECT n FROM c) ORDER BY id",
            // A `WITH` of the compound: the setup reads its tables, and the
            // recursive selects read the recursive table.
            "WITH RECURSIVE c(n) AS (WITH c(n) AS (SELECT 5) SELECT 1 UNION ALL \
             SELECT n + 1 FROM c LIMIT 4) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (WITH c(n) AS (SELECT 5) SELECT n FROM c UNION ALL \
             SELECT n + 1 FROM c LIMIT 4) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (WITH d(m) AS (SELECT 1) SELECT m FROM d UNION ALL \
             SELECT n + m FROM c, d WHERE n < 3) SELECT * FROM c",
            // A common table that is not recursive: no select names it.
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT 2) SELECT * FROM c",
            "WITH RECURSIVE c(n) AS (SELECT a FROM t INTERSECT SELECT 20) SELECT * FROM c",
        ],
    );
    check(&twins.ours);
}

#[test]
fn the_table_has_the_affinity_of_the_compound() {
    let twins = Twins::new("rec-affinity", SETUP);
    same(
        &twins.ours,
        &[
            // An integer column: the text '3' compares as a number.
            "WITH RECURSIVE c(n) AS (SELECT a FROM t WHERE id = 1 UNION ALL \
             SELECT n + 1 FROM c WHERE n < '13' LIMIT 20) SELECT n, typeof(n) FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < '3' LIMIT 10) \
             SELECT n FROM c",
            // A text column that a later select can make a number: no affinity.
            "WITH RECURSIVE c(n) AS (SELECT b FROM t WHERE id = 1 UNION ALL \
             SELECT n || 'x' FROM c WHERE length(n) < 3) SELECT n, typeof(n) FROM c",
            "WITH RECURSIVE c(n) AS (SELECT a FROM t WHERE id = 1 UNION ALL \
             SELECT n || '' FROM c WHERE n < 13 LIMIT 5) SELECT n, typeof(n) FROM c",
            "WITH RECURSIVE c(n) AS (SELECT CAST(1 AS TEXT) UNION ALL SELECT n + 1 FROM c \
             WHERE n < 3) SELECT n, typeof(n) FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3) \
             SELECT typeof(n), n = '2' FROM c",
        ],
    );
    check(&twins.ours);
}

#[test]
fn a_deep_recursion_uses_no_stack() {
    let twins = Twins::new("rec-deep", SETUP);
    same(
        &twins.ours,
        &[
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 100000) \
             SELECT count(*), sum(n), max(n) FROM c",
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 100000) \
             SELECT n FROM c WHERE n % 25000 = 0",
        ],
    );
}

#[test]
fn the_errors_of_recursive_tables() {
    let twins = Twins::new("rec-errors", SETUP);
    for sql in [
        // An aggregate in a recursive select.
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT count(*) FROM c) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT max(n) + 1 FROM c) \
         SELECT * FROM c LIMIT 3",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c GROUP BY n) \
         SELECT * FROM c LIMIT 3",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c HAVING n < 3) \
         SELECT * FROM c LIMIT 3",
        // The setup reads the table.
        "WITH RECURSIVE c(n) AS (SELECT n FROM c UNION ALL SELECT 1) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT n FROM c) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT (SELECT n FROM c)) \
         SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n FROM (SELECT * FROM c)) \
         SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 INTERSECT SELECT n FROM c) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 EXCEPT SELECT n FROM c) SELECT * FROM c",
        // A select that is not recursive after a recursive one.
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3 \
         UNION SELECT 5) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION SELECT n + 1 FROM c WHERE n < 3 \
         UNION ALL SELECT n + 2 FROM c WHERE n < 3) SELECT * FROM c",
        // Two references.
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT a.n FROM c AS a, c AS b) \
         SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT a.n FROM c AS a JOIN t, c AS b) \
         SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c \
         WHERE n IN (SELECT n FROM c)) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c \
         WHERE EXISTS (SELECT 1 FROM c)) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT (SELECT max(n) FROM c) FROM c) \
         SELECT * FROM c",
        // The number of columns.
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n, n FROM c) SELECT * FROM c",
        "WITH RECURSIVE c(n, m) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c) SELECT * FROM c",
        // A bad ORDER BY.
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3 \
         ORDER BY n) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3 \
         ORDER BY 2) SELECT * FROM c",
        // Other errors in a recursive select.
        "WITH RECURSIVE c(n) AS (SELECT nosuch UNION ALL SELECT n + 1 FROM c LIMIT 3) \
         SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL \
         SELECT abs(n - 9223372036854775807 - 2) FROM c LIMIT 3) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT nosuch FROM c) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT rowid FROM c) SELECT * FROM c",
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n FROM c, nosuch) SELECT * FROM c",
    ] {
        same_error(&twins.ours, sql);
    }
}
