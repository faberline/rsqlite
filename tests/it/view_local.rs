//! `CREATE VIEW`, `DROP VIEW` and a `SELECT` from a view, checked with rsqlite
//! alone: the expected values are written here, so these tests run without the
//! reference program.

use crate::reference::TempDir;
use rsqlite::{Database, Value};

fn row(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.to_string()).collect()
}

fn text(rows: &[Vec<Value>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|v| match v {
                    Value::Text(s) => s.clone(),
                    Value::Integer(n) => n.to_string(),
                    Value::Null => "NULL".into(),
                    other => format!("{other:?}"),
                })
                .collect()
        })
        .collect()
}

fn database(name: &str) -> (TempDir, Database) {
    let dir = TempDir::new(name);
    let mut db = Database::open(dir.file("local.db")).unwrap();
    db.query(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, n INTEGER, s TEXT); \
         INSERT INTO t(n, s) VALUES (10, 'x'), (20, 'y'), (20, 'z'), (NULL, 'w'), (5, 'v'); \
         CREATE TABLE u(tid INTEGER, w TEXT); \
         INSERT INTO u VALUES (1, 'p'), (1, 'q'), (3, 'r'), (NULL, 's'); \
         CREATE INDEX ix ON t(n);",
    )
    .unwrap();
    (dir, db)
}

fn rows(db: &mut Database, sql: &str) -> Vec<Vec<String>> {
    text(&db.query(sql).unwrap().rows)
}

fn error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

#[test]
fn a_view_is_read_as_a_table() {
    let (_dir, mut db) = database("view-local-read");
    db.query("CREATE VIEW v AS SELECT id, n, s FROM t WHERE n > 5")
        .unwrap();
    assert_eq!(
        rows(&mut db, "SELECT * FROM v ORDER BY id"),
        [
            row(&["1", "10", "x"]),
            row(&["2", "20", "y"]),
            row(&["3", "20", "z"])
        ]
    );
    assert_eq!(
        rows(&mut db, "SELECT id, s FROM v WHERE n = 20 ORDER BY id"),
        [row(&["2", "y"]), row(&["3", "z"])]
    );
    assert_eq!(rows(&mut db, "SELECT count(*) FROM v"), [row(&["3"])]);
    assert_eq!(
        rows(&mut db, "SELECT v.s FROM v ORDER BY v.id DESC LIMIT 2"),
        [row(&["z"]), row(&["y"])]
    );
}

#[test]
fn if_not_exists_and_the_column_list() {
    let (_dir, mut db) = database("view-local-names");
    db.query("CREATE VIEW k(first, second) AS SELECT n, s FROM t")
        .unwrap();
    db.query("CREATE VIEW IF NOT EXISTS k AS SELECT 1").unwrap();
    assert_eq!(
        rows(
            &mut db,
            "SELECT second, first FROM k ORDER BY first, second"
        ),
        [
            row(&["w", "NULL"]),
            row(&["v", "5"]),
            row(&["x", "10"]),
            row(&["y", "20"]),
            row(&["z", "20"])
        ]
    );
    db.query("DROP VIEW IF EXISTS nope").unwrap();
    db.query("DROP VIEW k").unwrap();
    db.query("DROP VIEW IF EXISTS k").unwrap();
    assert_eq!(error(&mut db, "SELECT * FROM k"), "no such table: k");
}

#[test]
fn a_view_over_a_view_and_a_join() {
    let (_dir, mut db) = database("view-local-chain");
    db.query("CREATE VIEW v1 AS SELECT id, n, s FROM t WHERE n IS NOT NULL")
        .unwrap();
    db.query("CREATE VIEW v2 AS SELECT s, n * 2 AS dbl FROM v1 WHERE n >= 10")
        .unwrap();
    assert_eq!(
        rows(&mut db, "SELECT * FROM v2 ORDER BY s"),
        [row(&["x", "20"]), row(&["y", "40"]), row(&["z", "40"])]
    );
    assert_eq!(
        rows(
            &mut db,
            "SELECT v1.s, u.w FROM v1 JOIN u ON u.tid = v1.id ORDER BY v1.s, u.w"
        ),
        [row(&["x", "p"]), row(&["x", "q"]), row(&["z", "r"])]
    );
    assert_eq!(
        rows(
            &mut db,
            "SELECT a.s FROM v1 AS a, v1 AS b WHERE a.id = b.id ORDER BY a.s LIMIT 1"
        ),
        [row(&["v"])]
    );
}

#[test]
fn a_view_reads_the_table_when_it_is_queried() {
    let (_dir, mut db) = database("view-local-live");
    db.query("CREATE VIEW v AS SELECT id, s FROM t").unwrap();
    db.query("INSERT INTO t(n, s) VALUES (99, 'new')").unwrap();
    assert_eq!(rows(&mut db, "SELECT count(*) FROM v"), [row(&["6"])]);
}

#[test]
fn a_view_with_an_error_when_it_is_read() {
    let (_dir, mut db) = database("view-local-errors");
    db.query("CREATE VIEW bad(a) AS SELECT n, s FROM t")
        .unwrap();
    assert_eq!(
        error(&mut db, "SELECT * FROM bad"),
        "expected 1 columns for 'bad' but got 2"
    );
    db.query("CREATE VIEW m AS SELECT * FROM nosuch").unwrap();
    assert_eq!(
        error(&mut db, "SELECT * FROM m"),
        "Parse error near line 2: no such table: main.nosuch"
    );
    db.query("CREATE VIEW c AS SELECT * FROM c").unwrap();
    assert_eq!(
        error(&mut db, "SELECT * FROM c"),
        "view c is circularly defined"
    );
    db.query("CREATE VIEW c1 AS SELECT * FROM c2").unwrap();
    db.query("CREATE VIEW c2 AS SELECT * FROM c1").unwrap();
    assert_eq!(
        error(&mut db, "SELECT * FROM c1"),
        "view c1 is circularly defined"
    );
}

#[test]
fn a_change_of_a_view_is_refused() {
    let (_dir, mut db) = database("view-local-change");
    db.query("CREATE VIEW v AS SELECT id, n FROM t").unwrap();
    assert_eq!(
        error(&mut db, "INSERT INTO v VALUES (9, 9)"),
        "cannot modify v because it is a view"
    );
    assert_eq!(
        error(&mut db, "UPDATE v SET n = 1"),
        "cannot modify v because it is a view"
    );
    assert_eq!(
        error(&mut db, "DELETE FROM v"),
        "cannot modify v because it is a view"
    );
    assert_eq!(rows(&mut db, "SELECT count(*) FROM t"), [row(&["5"])]);
}

#[test]
fn the_names_that_clash_are_refused() {
    let (_dir, mut db) = database("view-local-clash");
    assert_eq!(
        error(&mut db, "CREATE VIEW t AS SELECT 1"),
        "table t already exists"
    );
    // `IF NOT EXISTS` with a name that a table has: nothing is made.
    db.query("CREATE VIEW IF NOT EXISTS t AS SELECT 1").unwrap();
    assert_eq!(rows(&mut db, "SELECT count(*) FROM t"), [row(&["5"])]);
    assert_eq!(
        error(&mut db, "CREATE VIEW ix AS SELECT 1"),
        "there is already an index named ix"
    );
    assert_eq!(
        error(&mut db, "CREATE VIEW sqlite_v AS SELECT 1"),
        "object name reserved for internal use: sqlite_v"
    );
    db.query("CREATE VIEW v AS SELECT 1").unwrap();
    assert_eq!(
        error(&mut db, "CREATE VIEW v AS SELECT 2"),
        "view v already exists"
    );
    assert_eq!(error(&mut db, "CREATE TABLE v(a)"), "view v already exists");
    assert_eq!(
        error(&mut db, "DROP TABLE v"),
        "use DROP VIEW to delete view v"
    );
    assert_eq!(
        error(&mut db, "DROP VIEW t"),
        "use DROP TABLE to delete table t"
    );
    assert_eq!(error(&mut db, "DROP VIEW nope"), "no such view: nope");
}

#[test]
fn a_schema_name_before_a_view_name_is_unsupported() {
    let (_dir, mut db) = database("view-local-schema");
    assert!(error(&mut db, "CREATE VIEW main.v AS SELECT 1").starts_with("unsupported"));
    assert!(error(&mut db, "DROP VIEW main.v").starts_with("unsupported"));
    assert!(error(&mut db, "CREATE TEMP VIEW v AS SELECT 1").starts_with("unsupported"));
}

#[test]
fn a_dropped_view_is_gone_and_the_names_are_free() {
    let (_dir, mut db) = database("view-local-drop");
    db.query("CREATE VIEW v AS SELECT 1; DROP VIEW v").unwrap();
    assert_eq!(error(&mut db, "SELECT * FROM v"), "no such table: v");
    db.query("CREATE TABLE v(a)").unwrap();
    assert_eq!(rows(&mut db, "SELECT count(*) FROM v"), [row(&["0"])]);
}
