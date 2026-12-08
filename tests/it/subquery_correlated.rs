//! Correlated subqueries, compared with the reference program: an inner query
//! that names a column of an outer query, in each place of a `SELECT`, with
//! NULLs, empty results, more than one level and `GROUP BY`.

use crate::differential::{rsqlite_rows, same, same_error};
use crate::reference::{self, TempDir};
use std::path::PathBuf;

/// The tables `d` (departments) and `e` (employees). An employee has no
/// department, a department has no employee, and a pay is NULL.
fn staff_db(dir: &TempDir) -> PathBuf {
    let db = dir.file("staff.db");
    let script = "CREATE TABLE d(id INTEGER PRIMARY KEY, name TEXT);\n\
        CREATE TABLE e(id INTEGER PRIMARY KEY, d INTEGER, pay, name TEXT);\n\
        INSERT INTO d VALUES (1, 'a'), (2, 'b'), (3, 'c');\n\
        INSERT INTO e VALUES (1, 1, 10, 'x'), (2, 1, 20, 'y'), (3, 2, 30, 'z'),\n\
        (4, NULL, 40, 'w'), (5, 2, NULL, 'v');\n";
    reference::exec(&db, script).unwrap();
    db
}

/// The tables `t` (two rows), `u` (one row) and `z` (empty), with no
/// declared types.
fn small_db(dir: &TempDir) -> PathBuf {
    let db = dir.file("small.db");
    let script = "CREATE TABLE t(a);\n\
        CREATE TABLE u(b);\n\
        CREATE TABLE z(c);\n\
        INSERT INTO t VALUES (1), (2);\n\
        INSERT INTO u VALUES (2);\n";
    reference::exec(&db, script).unwrap();
    db
}

#[test]
fn a_scalar_subquery_runs_for_each_outer_row() {
    let dir = TempDir::new("correlated-scalar");
    let db = staff_db(&dir);
    same(
        &db,
        &[
            "SELECT name, (SELECT count(*) FROM e WHERE e.d = d.id) FROM d",
            "SELECT name, (SELECT name FROM e WHERE e.d = d.id ORDER BY name) FROM d",
            "SELECT id, (SELECT id FROM e WHERE e.d = d.id ORDER BY id DESC LIMIT 1 OFFSET 1) FROM d",
            "SELECT (SELECT rowid FROM e WHERE e.id = d.rowid) FROM d",
            "SELECT (SELECT id FROM d AS x WHERE x.id = y.id) FROM d AS y",
            "SELECT (SELECT name) FROM d",
            "SELECT (SELECT count(*) FROM e WHERE e.d = d.id) FROM d WHERE id > 5",
            "SELECT DISTINCT (SELECT count(*) FROM e WHERE e.d = d.id) FROM d",
            "SELECT sum((SELECT count(*) FROM e WHERE e.d = d.id)) FROM d",
            "SELECT max(id), (SELECT name FROM e WHERE e.d = d.id) FROM d WHERE id > 5",
        ],
    );
}

#[test]
fn a_correlated_subquery_in_where_and_order_by() {
    let dir = TempDir::new("correlated-where");
    let db = staff_db(&dir);
    same(
        &db,
        &[
            "SELECT name FROM e WHERE pay > (SELECT avg(pay) FROM e AS e2 WHERE e2.d = e.d)",
            "SELECT name FROM e WHERE pay = (SELECT pay FROM e AS x WHERE x.id = e.id)",
            "SELECT count(*) FROM d WHERE (SELECT count(*) FROM e WHERE e.d = d.id) = 0",
            "SELECT id FROM d WHERE (SELECT d FROM e WHERE e.id = d.id) IS NULL",
            "SELECT e.id FROM e WHERE e.d = (SELECT id FROM d WHERE id = e.d)",
            "SELECT name, (SELECT max(pay) FROM e WHERE e.d = d.id) AS m FROM d ORDER BY m DESC",
            "SELECT name FROM d ORDER BY (SELECT count(*) FROM e WHERE e.d = d.id), name",
            "SELECT d.name, e.name FROM d LEFT JOIN e ON e.d = d.id \
             AND e.pay = (SELECT max(pay) FROM e AS x WHERE x.d = d.id)",
        ],
    );
}

#[test]
fn exists_and_in_with_a_correlated_subquery() {
    let dir = TempDir::new("correlated-exists-in");
    let db = staff_db(&dir);
    same(
        &db,
        &[
            "SELECT name FROM d WHERE EXISTS (SELECT 1 FROM e WHERE e.d = d.id)",
            "SELECT name FROM d WHERE NOT EXISTS (SELECT 1 FROM e WHERE e.d = d.id)",
            "SELECT name FROM d WHERE id IN (SELECT d FROM e WHERE e.pay > d.id * 10)",
            "SELECT name FROM d WHERE id NOT IN (SELECT d FROM e WHERE e.name > d.name)",
            "SELECT id FROM d WHERE id IN (SELECT d.id FROM e)",
            "SELECT id FROM e WHERE d IN (SELECT id FROM d WHERE d.name < e.name)",
            "SELECT id, pay IN (SELECT pay FROM e AS x WHERE x.d = e.d) FROM e",
            "SELECT id, pay NOT IN (SELECT pay FROM e AS x WHERE x.d = e.d) FROM e",
        ],
    );
}

#[test]
fn a_correlated_subquery_with_group_by_and_having() {
    let dir = TempDir::new("correlated-group");
    let db = staff_db(&dir);
    same(
        &db,
        &[
            "SELECT d, (SELECT name FROM d WHERE d.id = e.d) FROM e GROUP BY d",
            "SELECT d, count(*), (SELECT count(*) FROM e AS x WHERE x.d = e.d) FROM e GROUP BY d",
            "SELECT d FROM e GROUP BY d HAVING (SELECT count(*) FROM d WHERE d.id = e.d) > 0",
            "SELECT (SELECT count(*) FROM e WHERE e.d = d.id) AS c FROM d GROUP BY c",
            "SELECT count(*), (SELECT count(*) FROM e WHERE e.d = d.id) FROM d WHERE id > 5",
        ],
    );
}

#[test]
fn nested_correlated_subqueries() {
    let dir = TempDir::new("correlated-nested");
    let db = staff_db(&dir);
    same(
        &db,
        &[
            "SELECT (SELECT (SELECT d.name FROM e WHERE e.id = 1)) FROM d",
            "SELECT name FROM d WHERE (SELECT count(*) FROM e WHERE e.d = d.id AND EXISTS \
             (SELECT 1 FROM d AS dd WHERE dd.id = e.d AND d.id = 1)) > 0",
            "SELECT x.n FROM (SELECT name AS n, (SELECT count(*) FROM e WHERE e.d = d.id) AS c \
             FROM d) AS x WHERE c > 1",
            "SELECT id, (SELECT c FROM (SELECT count(*) AS c FROM e WHERE e.d = d.id)) FROM d",
        ],
    );
}

#[test]
fn the_innermost_name_wins_and_the_rowid_of_an_outer_table() {
    let dir = TempDir::new("correlated-names");
    let db = small_db(&dir);
    same(
        &db,
        &[
            "SELECT (SELECT b FROM u WHERE b = a) FROM t",
            "SELECT (SELECT b FROM u WHERE b = t.a) FROM t",
            "SELECT (SELECT a FROM t AS x WHERE x.a = 2) FROM t",
            "SELECT a AS b, (SELECT count(*) FROM u ORDER BY b) FROM t",
            "SELECT a FROM t ORDER BY (SELECT b FROM u WHERE b = t.a) DESC, a",
            "SELECT (SELECT u.rowid FROM u WHERE b = t.rowid + 1) FROM t",
            "SELECT (SELECT oid) FROM t",
            "SELECT (SELECT c FROM z WHERE c = a), EXISTS (SELECT 1 FROM z WHERE c = a) FROM t",
            "SELECT (SELECT count(*) FROM u WHERE b = c) FROM z",
            "SELECT (SELECT b + a AS k FROM u ORDER BY k) FROM t",
            "SELECT (SELECT b AS k FROM u GROUP BY k HAVING k > a) FROM t",
            "SELECT max(a) IN (SELECT b FROM u), count(*) IN (SELECT 1) FROM t",
            "SELECT a, a IN (SELECT b FROM u WHERE b >= a), count(*) FROM t GROUP BY a",
            "SELECT a IN (SELECT b FROM u WHERE b = a) FROM t GROUP BY 1",
        ],
    );
}

#[test]
fn the_affinity_of_a_subquery_result_column() {
    let dir = TempDir::new("correlated-affinity");
    let db = staff_db(&dir);
    same(
        &db,
        &[
            "SELECT id FROM d WHERE '1' = (SELECT d FROM e WHERE e.id = d.id)",
            "SELECT id FROM d WHERE '1' = (SELECT d FROM e WHERE e.id = 1)",
            "SELECT id FROM d WHERE id = (SELECT '1' WHERE d.id = 1)",
            "SELECT 1 WHERE '1' IN (SELECT d FROM e)",
            "SELECT id FROM d WHERE '1' IN (SELECT d FROM e WHERE e.id = d.id)",
        ],
    );
}

#[test]
fn errors_in_a_correlated_subquery() {
    let dir = TempDir::new("correlated-errors");
    let db = staff_db(&dir);
    same_error(
        &db,
        "SELECT (SELECT id, name FROM e WHERE e.d = d.id) FROM d",
    );
    same_error(&db, "SELECT (SELECT nope FROM e WHERE e.d = d.id) FROM d");
    same_error(
        &db,
        "SELECT id FROM d WHERE (SELECT id, 1 FROM e WHERE e.d = d.id) = 1",
    );
    same_error(&db, "SELECT (SELECT name) FROM d, d AS d2");
    same_error(&db, "SELECT (SELECT x.name FROM e) FROM d");
    let small = small_db(&dir);
    same_error(&small, "SELECT (SELECT rowid FROM u, t AS t3) FROM t");
    same_error(
        &small,
        "SELECT max(a) IN (SELECT b FROM u) FROM t GROUP BY 1",
    );
}

#[test]
fn an_aggregate_of_an_outer_query_in_a_subquery_is_unsupported() {
    let dir = TempDir::new("correlated-outer-aggregate");
    let db = staff_db(&dir);
    for sql in [
        "SELECT (SELECT max(e.pay)) FROM e GROUP BY d",
        "SELECT (SELECT count(d.id) FROM e) FROM d",
    ] {
        let error = rsqlite_rows(&db, sql).unwrap_err();
        assert_eq!(
            error, "unsupported: an aggregate of an outer query in a subquery",
            "{sql}"
        );
    }
}
