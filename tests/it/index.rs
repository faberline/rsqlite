//! `CREATE INDEX` and `DROP INDEX` of rsqlite, compared with the reference
//! program.
//!
//! The reference program reads the files that rsqlite changes, and each
//! query gives the same rows in the file of rsqlite and in the file that the
//! reference program changed with the same statements.

use crate::differential::same_error;
use crate::reference::{self, TempDir, Val};
use rsqlite::Database;

/// A table of 3000 rows with long text, made by the reference program.
const SETUP: &str = "PRAGMA page_size = 512;
     CREATE TABLE t(a TEXT, b);
     WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
     INSERT INTO t SELECT printf('%0300d', i % 3000), i FROM n;
     INSERT INTO t VALUES (NULL, -1);";

#[test]
fn rsqlite_index_passes_the_integrity_check() {
    let dir = TempDir::new("index-check");
    let db = dir.file("a.db");
    reference::exec(&db, SETUP).unwrap();
    let mut database = Database::open(&db).unwrap();
    database.query("CREATE INDEX t_a ON t(a)").unwrap();
    database.query("CREATE UNIQUE INDEX t_b ON t(b)").unwrap();
    let result = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(result, [[Val::Text("ok".into())]]);
    database.query("DROP INDEX t_a").unwrap();
    let result = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(result, [[Val::Text("ok".into())]]);
}

#[test]
fn the_reference_reads_an_index_of_rsqlite() {
    let dir = TempDir::new("index-read");
    let (theirs, ours) = (dir.file("theirs.db"), dir.file("ours.db"));
    reference::exec(&theirs, SETUP).unwrap();
    reference::exec(&theirs, "CREATE INDEX t_a ON t(a)").unwrap();
    reference::exec(&ours, SETUP).unwrap();
    Database::open(&ours)
        .unwrap()
        .query("CREATE INDEX t_a ON t(a)")
        .unwrap();
    let queries = [
        "SELECT b FROM t WHERE a = printf('%0300d', 7) ORDER BY b",
        "SELECT count(*) FROM t WHERE b > 10",
        "SELECT type, name, tbl_name, sql FROM sqlite_schema WHERE type = 'index'",
    ];
    for query in queries {
        let want = reference::query(&theirs, query).unwrap();
        let got = reference::query(&ours, query).unwrap();
        assert_eq!(got, want, "{query}");
    }
}

#[test]
fn index_errors_are_the_same() {
    let dir = TempDir::new("index-errors");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a, b); INSERT INTO t VALUES (1, 2), (1, 3); CREATE INDEX i ON t(b);
         CREATE TABLE u(x UNIQUE);",
    )
    .unwrap();
    for sql in [
        "CREATE INDEX i ON nope(a)",
        "CREATE INDEX j ON t(zzz)",
        "CREATE INDEX t ON t(a)",
        "CREATE INDEX i ON t(a)",
        "DROP INDEX nope",
        "CREATE UNIQUE INDEX u ON t(a)",
        "DROP INDEX sqlite_autoindex_u_1",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn drop_index_keeps_an_automatic_index() {
    let dir = TempDir::new("index-auto");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE u(x UNIQUE); INSERT INTO u VALUES (1);").unwrap();
    let error = Database::open(&db)
        .unwrap()
        .query("DROP INDEX sqlite_autoindex_u_1")
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "index associated with UNIQUE or PRIMARY KEY constraint cannot be dropped"
    );
    let result = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(result, [[Val::Text("ok".into())]]);
    let rows =
        reference::query(&db, "SELECT name FROM sqlite_schema WHERE type = 'index'").unwrap();
    assert_eq!(rows, [[Val::Text("sqlite_autoindex_u_1".into())]]);
}

#[test]
fn if_not_exists_and_if_exists_are_the_same() {
    let dir = TempDir::new("index-if");
    let (theirs, ours) = (dir.file("theirs.db"), dir.file("ours.db"));
    reference::exec(&theirs, "CREATE TABLE t(a)").unwrap();
    reference::exec(&ours, "CREATE TABLE t(a)").unwrap();
    let script = "CREATE INDEX IF NOT EXISTS i ON t(a);
         CREATE INDEX IF NOT EXISTS i ON t(a);
         DROP INDEX IF EXISTS nope;";
    reference::exec(&theirs, script).unwrap();
    Database::open(&ours).unwrap().query(script).unwrap();
    let query = "SELECT type, name, tbl_name, sql FROM sqlite_schema WHERE type = 'index'";
    let want = reference::query(&theirs, query).unwrap();
    let got = reference::query(&ours, query).unwrap();
    assert_eq!(got, want);
    assert_eq!(got.len(), 1);
}
