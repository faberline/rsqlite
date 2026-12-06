//! SELECT DISTINCT and SELECT ALL, compared with the reference program.

use crate::differential::same;
use crate::reference::{self, TempDir, Val};
use rsqlite::Database;

/// Values of each storage class, `1` and `1.0` in one class, and text that
/// looks like a number in another class.
const KINDS_SETUP: &str = "CREATE TABLE t(i, r, s, b, n); \
    INSERT INTO t VALUES \
    (1, 1.5, 'a', x'01', NULL), \
    (1, 1.5, 'a', x'01', NULL), \
    (1.0, 2.5, 'A', x'02', NULL), \
    (2, 2.5, 'a', x'01', 3), \
    (NULL, NULL, NULL, NULL, 3), \
    (NULL, NULL, NULL, NULL, 3), \
    ('1', 1.5, 'b', x'0102', 4);";

#[test]
fn distinct_drops_equal_rows_of_each_kind() {
    let dir = TempDir::new("distinct-kinds");
    let db = dir.path().join("a.db");
    reference::exec(&db, KINDS_SETUP).unwrap();
    same(
        &db,
        &[
            "SELECT DISTINCT i FROM t",
            "SELECT DISTINCT r FROM t",
            "SELECT DISTINCT s FROM t",
            "SELECT DISTINCT b FROM t",
            "SELECT DISTINCT n FROM t",
            "SELECT DISTINCT i, r FROM t",
            "SELECT DISTINCT i, r, s, b, n FROM t",
            "SELECT DISTINCT * FROM t",
            "SELECT DISTINCT 1 FROM t",
            "SELECT DISTINCT i + 0 FROM t",
            "SELECT DISTINCT i FROM t WHERE r > 1",
            "SELECT ALL i FROM t",
            "SELECT ALL * FROM t",
        ],
    );
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

#[test]
fn distinct_with_order_by_limit_and_offset() {
    let dir = TempDir::new("distinct-order");
    let db = dir.path().join("a.db");
    reference::exec(&db, KINDS_SETUP).unwrap();
    same(
        &db,
        &[
            "SELECT DISTINCT i FROM t ORDER BY i",
            "SELECT DISTINCT i FROM t ORDER BY i DESC",
            "SELECT DISTINCT i, r FROM t ORDER BY 2, 1",
            "SELECT DISTINCT s FROM t ORDER BY s LIMIT 2",
            "SELECT DISTINCT s FROM t ORDER BY s LIMIT 2 OFFSET 1",
            "SELECT DISTINCT s FROM t ORDER BY s LIMIT 1 OFFSET 10",
            "SELECT DISTINCT i AS x FROM t ORDER BY x",
            "SELECT DISTINCT n FROM t ORDER BY n DESC LIMIT 5",
            "SELECT DISTINCT s FROM t ORDER BY n, s",
        ],
    );
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

#[test]
fn distinct_on_an_empty_table_and_without_from() {
    let dir = TempDir::new("distinct-empty");
    let db = dir.path().join("a.db");
    reference::exec(&db, "CREATE TABLE e(a, b);").unwrap();
    same(
        &db,
        &[
            "SELECT DISTINCT a FROM e",
            "SELECT DISTINCT * FROM e",
            "SELECT DISTINCT 1",
            "SELECT DISTINCT 1, 1",
            "SELECT ALL 1",
            "SELECT DISTINCT NULL",
        ],
    );
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

#[test]
fn distinct_with_many_rows() {
    let dir = TempDir::new("distinct-many");
    let db = dir.path().join("a.db");
    reference::exec(
        &db,
        "CREATE TABLE m(a, b); \
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600) \
         INSERT INTO m SELECT i % 7, i % 3 FROM n;",
    )
    .unwrap();
    same(
        &db,
        &[
            "SELECT DISTINCT a FROM m ORDER BY a",
            "SELECT DISTINCT a, b FROM m ORDER BY a, b",
            "SELECT DISTINCT b FROM m ORDER BY b DESC",
        ],
    );
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

#[test]
fn is_distinct_from_is_still_unsupported() {
    let dir = TempDir::new("distinct-is");
    let db = dir.path().join("a.db");
    reference::exec(&db, "CREATE TABLE e(a, b);").unwrap();
    let mut database = Database::open(&db).unwrap();
    let error = database
        .query("SELECT a FROM e WHERE a IS DISTINCT FROM 1")
        .unwrap_err();
    assert!(error.to_string().contains("IS DISTINCT FROM"), "{error}");
}

#[test]
fn distinct_over_a_join() {
    let dir = TempDir::new("distinct-join");
    let db = dir.path().join("a.db");
    reference::exec(
        &db,
        "CREATE TABLE a(id, n); \
         INSERT INTO a VALUES (1, 'x'), (2, 'y'), (3, 'x'); \
         CREATE TABLE b(aid, v); \
         INSERT INTO b VALUES (1, 10), (1, 10), (2, 10), (3, NULL), (3, 20);",
    )
    .unwrap();
    same(
        &db,
        &[
            "SELECT DISTINCT a.n FROM a, b",
            "SELECT DISTINCT b.v FROM a JOIN b ON a.id = b.aid",
            "SELECT DISTINCT a.n, b.v FROM a JOIN b ON a.id = b.aid ORDER BY a.n, b.v",
            "SELECT ALL b.v FROM a JOIN b ON a.id = b.aid",
        ],
    );
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

/// `README.md` names `SELECT DISTINCT` and `SELECT ALL` as supported.
#[test]
fn readme_names_select_distinct() {
    let readme = include_str!("../../README.md");
    let start = readme
        .find("\n## Supported SQL")
        .expect("heading Supported SQL");
    let end = readme
        .find("\n## Not supported\n")
        .expect("heading Not supported");
    assert!(start < end);
    let supported = &readme[start..end];
    assert!(
        supported.contains("`SELECT DISTINCT` drops the rows"),
        "no line in Supported SQL"
    );
    assert!(supported.contains("`SELECT ALL`"));
    let not_supported = &readme[end..];
    assert!(
        !not_supported.contains("SELECT DISTINCT"),
        "SELECT DISTINCT is supported"
    );
}
