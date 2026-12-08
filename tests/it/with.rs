//! `WITH` (non-recursive common table expressions), compared with the
//! reference program, and the forms that are still unsupported.

use crate::differential::{same, same_error, same_names};
use crate::reference::{self, TempDir};
use crate::write::Twins;
use rsqlite::Database;
use std::path::PathBuf;

const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT);\n\
    CREATE TABLE u(id INTEGER PRIMARY KEY, t_id INTEGER, c TEXT);\n\
    INSERT INTO t(a, b) VALUES (1,'x'),(2,'y'),(3,'z'),(NULL,'n');\n\
    INSERT INTO u(t_id, c) VALUES (1,'p'),(1,'q'),(3,'r'),(9,'s');\n\
    CREATE VIEW v AS SELECT a FROM t;\n";

fn with_db(dir: &TempDir) -> PathBuf {
    let db = dir.file("with.db");
    reference::exec(&db, SETUP).unwrap();
    db
}

#[test]
fn a_cte_is_a_table_in_from() {
    let dir = TempDir::new("with-from");
    let db = with_db(&dir);
    same(
        &db,
        &[
            "WITH x AS (SELECT a, b FROM t WHERE a > 1) SELECT * FROM x ORDER BY a",
            "WITH x AS (SELECT a FROM t) SELECT count(*), sum(a) FROM x",
            "WITH x AS (SELECT a FROM t) SELECT x.a FROM x ORDER BY 1",
            "WITH x AS (SELECT a FROM t) SELECT y.a FROM x AS y ORDER BY 1",
            "WITH x AS (SELECT a FROM t) SELECT * FROM x UNION ALL SELECT a FROM x ORDER BY 1",
        ],
    );
}

#[test]
fn a_cte_in_a_join_and_two_ctes() {
    let dir = TempDir::new("with-join");
    let db = with_db(&dir);
    same(
        &db,
        &[
            "WITH x AS (SELECT id, a FROM t), y AS (SELECT t_id, c FROM u) SELECT x.a, y.c FROM x JOIN y ON x.id = y.t_id ORDER BY 1, 2",
            "WITH x AS (SELECT id, a FROM t), y AS (SELECT t_id, c FROM u) SELECT x.a, y.c FROM x LEFT JOIN y ON x.id = y.t_id ORDER BY 1, 2",
            "WITH x AS (SELECT id, a FROM t) SELECT p.a, q.a FROM x p JOIN x q ON p.id < q.id ORDER BY 1, 2",
        ],
    );
}

#[test]
fn a_later_cte_uses_an_earlier_one() {
    let dir = TempDir::new("with-later");
    let db = with_db(&dir);
    same(
        &db,
        &["WITH x AS (SELECT a FROM t WHERE a IS NOT NULL), y AS (SELECT a * 10 AS ten FROM x) SELECT ten FROM y ORDER BY 1"],
    );
}

#[test]
fn a_column_list_renames_the_columns() {
    let dir = TempDir::new("with-columns");
    let db = with_db(&dir);
    same(
        &db,
        &[
            "WITH x(p, q) AS (SELECT a, b FROM t) SELECT p, q FROM x ORDER BY 1",
            "WITH x(p) AS (SELECT a FROM t) SELECT p AS r FROM x ORDER BY 1",
        ],
    );
    same_names(
        &db,
        "WITH x(p, q) AS (SELECT a, b FROM t) SELECT * FROM x ORDER BY 1",
    );
    same_names(
        &db,
        "WITH x(p) AS (SELECT a FROM t) SELECT p AS r FROM x ORDER BY 1",
    );
}

#[test]
fn a_cte_hides_a_table_and_a_view() {
    let dir = TempDir::new("with-hide");
    let db = with_db(&dir);
    same(
        &db,
        &[
            "WITH t AS (SELECT 100 AS a) SELECT a FROM t",
            "WITH v AS (SELECT 7 AS a) SELECT a FROM v",
            "SELECT count(*) FROM t",
        ],
    );
}

#[test]
fn with_before_insert_update_delete_and_in_subqueries() {
    let twins = Twins::new("with-write", SETUP);
    assert!(twins.step(
        "WITH x AS (SELECT a FROM t WHERE a IS NOT NULL) INSERT INTO u(t_id, c) SELECT a, 'w' FROM x"
    ));
    assert!(twins.step("WITH x AS (SELECT 1 AS n) UPDATE u SET c = 'k' WHERE t_id = 3"));
    assert!(twins.step("WITH x AS (SELECT 1 AS n) DELETE FROM u WHERE t_id = 9"));
    twins.compare(&["t", "u"]);

    let dir = TempDir::new("with-subqueries");
    let db = with_db(&dir);
    same(
        &db,
        &[
            "SELECT a FROM t WHERE a IN (WITH x AS (SELECT 3 AS n) SELECT n FROM x) ORDER BY 1",
            "SELECT (WITH x AS (SELECT 5 AS n) SELECT n FROM x)",
            "SELECT a FROM t WHERE EXISTS (WITH x AS (SELECT 1 AS n) SELECT n FROM x) ORDER BY 1",
            "SELECT * FROM (WITH x AS (SELECT 4 AS n) SELECT n FROM x) AS s",
        ],
    );
}

#[test]
fn a_cte_is_not_visible_after_its_subquery() {
    let dir = TempDir::new("with-scope");
    let db = with_db(&dir);
    same_error(
        &db,
        "SELECT (WITH x AS (SELECT 1) SELECT * FROM x) + (SELECT count(*) FROM x)",
    );
}

#[test]
fn the_errors_of_with() {
    let dir = TempDir::new("with-errors");
    let db = with_db(&dir);
    same_error(&db, "WITH x(p) AS (SELECT a, b FROM t) SELECT * FROM x");
    same_error(&db, "WITH x AS (SELECT 1), x AS (SELECT 2) SELECT * FROM x");
    same_error(&db, "WITH x AS (SELECT * FROM x) SELECT * FROM x");
    same_error(
        &db,
        "WITH x AS (SELECT 1 WHERE 1 IN (SELECT 1 FROM x)) SELECT * FROM x",
    );
}

#[test]
fn the_unsupported_forms_of_with() {
    let dir = TempDir::new("with-unsupported");
    let db = dir.file("unsupported.db");
    let mut database = Database::open(&db).unwrap();
    let mut error = |sql: &str| database.query(sql).unwrap_err().to_string();
    assert_eq!(
        error("WITH RECURSIVE x(n) AS (SELECT 1) SELECT n FROM x"),
        "unsupported: WITH RECURSIVE"
    );
    assert_eq!(
        error("WITH x AS MATERIALIZED (SELECT 1) SELECT * FROM x"),
        "unsupported: a MATERIALIZED hint"
    );
    assert_eq!(
        error("WITH x AS NOT MATERIALIZED (SELECT 1) SELECT * FROM x"),
        "unsupported: a MATERIALIZED hint"
    );
    assert_eq!(
        error("WITH x AS (SELECT 1 UNION SELECT 2) SELECT * FROM x"),
        "unsupported: a compound SELECT"
    );
    assert_eq!(
        error("WITH x AS (VALUES (1)) SELECT * FROM x"),
        "unsupported: a subquery"
    );
    assert_eq!(
        error("WITH x(p) AS (SELECT * FROM t) SELECT * FROM x"),
        "unsupported: a column list on a CTE with *"
    );
    assert!(error("WITH x AS (SELECT 1) CREATE TABLE z(a)").contains("syntax error"));
    assert_eq!(
        error("INSERT INTO u WITH x AS (SELECT 1) SELECT 1, 1, 'z'"),
        "unsupported: INSERT with a WITH clause"
    );
}
