//! `CREATE INDEX` and `DROP INDEX` of rsqlite, compared with the reference
//! program.
//!
//! The reference program reads the files that rsqlite changes, and each
//! query gives the same rows in the file of rsqlite and in the file that the
//! reference program changed with the same statements.

use crate::differential::{same, same_all, same_error};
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

#[test]
fn rsqlite_changes_keep_the_integrity() {
    let dir = TempDir::new("index-changes");
    let db = dir.file("a.db");
    reference::exec(&db, SETUP).unwrap();
    reference::exec(
        &db,
        "CREATE INDEX t_a ON t(a); CREATE UNIQUE INDEX t_b ON t(b);",
    )
    .unwrap();
    Database::open(&db)
        .unwrap()
        .query(
            "INSERT INTO t VALUES ('000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000005000', 5000);
             UPDATE t SET b = b + 10000 WHERE b < 500;
             DELETE FROM t WHERE b % 3 = 0;",
        )
        .unwrap();
    let result = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(result, [[Val::Text("ok".into())]]);
}

#[test]
fn the_same_changes_give_the_same_rows() {
    let dir = TempDir::new("index-same-rows");
    let (theirs, ours) = (dir.file("theirs.db"), dir.file("ours.db"));
    let indexes = "CREATE INDEX t_a ON t(a); CREATE UNIQUE INDEX t_b ON t(b);";
    let changes = "INSERT INTO t VALUES ('000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000005000', 5000);
         UPDATE t SET b = b + 10000 WHERE b < 500;
         DELETE FROM t WHERE b % 3 = 0;";
    reference::exec(&theirs, SETUP).unwrap();
    reference::exec(&theirs, indexes).unwrap();
    reference::exec(&theirs, changes).unwrap();
    reference::exec(&ours, SETUP).unwrap();
    reference::exec(&ours, indexes).unwrap();
    Database::open(&ours).unwrap().query(changes).unwrap();
    let queries = [
        "SELECT count(*), sum(b) FROM t",
        "SELECT b FROM t WHERE a = printf('%0300d', 7) ORDER BY b",
        "SELECT a, b FROM t ORDER BY b LIMIT 20",
    ];
    for query in queries {
        let want = reference::query(&theirs, query).unwrap();
        let got = reference::query(&ours, query).unwrap();
        assert_eq!(got, want, "{query}");
    }
}

#[test]
fn a_unique_conflict_is_the_same_error() {
    let dir = TempDir::new("index-conflict");
    let db = dir.file("a.db");
    reference::exec(&db, SETUP).unwrap();
    reference::exec(&db, "CREATE UNIQUE INDEX t_b ON t(b)").unwrap();
    let sql = "INSERT INTO t VALUES ('q', 1)";
    same_error(&db, sql);
    let result = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(result, [[Val::Text("ok".into())]]);
}

#[test]
fn automatic_index_rows_are_the_same() {
    let dir = TempDir::new("index-autoindex");
    let statements = [
        "CREATE TABLE t(a UNIQUE, b TEXT PRIMARY KEY, c)",
        "CREATE TABLE t(a, b, UNIQUE(a, b), UNIQUE(b, a), PRIMARY KEY(b, a))",
        "CREATE TABLE t(a UNIQUE, b, UNIQUE(a))",
        "CREATE TABLE t(a INTEGER PRIMARY KEY UNIQUE, b UNIQUE)",
        "CREATE TABLE T(a UNIQUE)",
    ];
    for (number, sql) in statements.iter().enumerate() {
        let (theirs, ours) = (
            dir.file(&format!("theirs{number}.db")),
            dir.file(&format!("ours{number}.db")),
        );
        reference::exec(&theirs, sql).unwrap();
        reference::exec(&ours, "CREATE TABLE seed(x); DROP TABLE seed;").unwrap();
        Database::open(&ours).unwrap().query(sql).unwrap();
        let query = "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY rowid";
        let want = reference::query(&theirs, query).unwrap();
        let got = reference::query(&ours, query).unwrap();
        assert_eq!(got, want, "{sql}");
        let check = reference::query(&ours, "PRAGMA integrity_check").unwrap();
        assert_eq!(check, [[Val::Text("ok".into())]], "{sql}");
    }
}

#[test]
fn a_unique_conflict_of_a_table_key() {
    let dir = TempDir::new("index-table-key");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE seed(x); DROP TABLE seed;").unwrap();
    Database::open(&db)
        .unwrap()
        .query("CREATE TABLE t(a, b, c TEXT PRIMARY KEY, UNIQUE(a, b))")
        .unwrap();
    // NULL values never conflict, in the key and in the text primary key.
    Database::open(&db)
        .unwrap()
        .query(
            "INSERT INTO t VALUES (1, 2, 'x'), (NULL, 2, 'y'), (NULL, 2, 'z'),
             (1, NULL, NULL), (1, NULL, NULL)",
        )
        .unwrap();
    same_error(&db, "INSERT INTO t VALUES (1, 2, 'q')");
    same_error(&db, "INSERT INTO t VALUES (7, 8, 'x')");
    let rows = reference::query(&db, "SELECT count(*) FROM t").unwrap();
    assert_eq!(rows, [[Val::Int(5)]]);
    let check = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(check, [[Val::Text("ok".into())]]);
}

#[test]
fn update_and_delete_keep_an_automatic_index() {
    const KEYED: &str = "PRAGMA page_size = 512;
         CREATE TABLE t(a TEXT UNIQUE, b);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
         INSERT INTO t SELECT printf('%0300d', i), i FROM n;";
    let dir = TempDir::new("index-autoindex-change");
    let (theirs, ours) = (dir.file("theirs.db"), dir.file("ours.db"));
    reference::exec(&theirs, KEYED).unwrap();
    reference::exec(&ours, KEYED).unwrap();
    // The same keys as `printf('%0300d', i)` of the reference; rsqlite has no printf.
    let key = |i: u32| format!("'{i:0>300}'");
    let steps = [
        "UPDATE t SET a = a || 'x' WHERE b % 7 = 0".to_string(),
        "DELETE FROM t WHERE b % 3 = 0".to_string(),
        // The key of b = 3 was deleted, so it can be used again.
        format!("INSERT INTO t VALUES ({}, 9000)", key(3)),
    ];
    for sql in &steps {
        Database::open(&ours).unwrap().query(sql).unwrap();
        reference::exec(&theirs, sql).unwrap();
        let check = reference::query(&ours, "PRAGMA integrity_check").unwrap();
        assert_eq!(check, [[Val::Text("ok".into())]], "{sql}");
        let query = "SELECT count(*), sum(b) FROM t";
        let want = reference::query(&theirs, query).unwrap();
        let got = reference::query(&ours, query).unwrap();
        assert_eq!(got, want, "{sql}");
    }
    // The key of b = 1 is still in the table, so a second one is a conflict.
    same_error(&ours, &format!("INSERT INTO t VALUES ({}, 9001)", key(1)));
}

#[test]
fn a_table_made_by_rsqlite_is_read_by_the_reference() {
    let dir = TempDir::new("index-made");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE seed(x); DROP TABLE seed;").unwrap();
    Database::open(&db)
        .unwrap()
        .query("CREATE TABLE t(a UNIQUE, b, UNIQUE(b))")
        .unwrap();
    Database::open(&db)
        .unwrap()
        .query("INSERT INTO t VALUES (1, 2), (3, 4)")
        .unwrap();
    let rows = reference::query(&db, "SELECT a, b FROM t ORDER BY a").unwrap();
    assert_eq!(
        rows,
        [[Val::Int(1), Val::Int(2)], [Val::Int(3), Val::Int(4)]]
    );
    let check = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(check, [[Val::Text("ok".into())]]);
    same_error(&db, "INSERT INTO t VALUES (1, 9)");
}

#[test]
fn a_missing_key_column_is_the_same_error() {
    let dir = TempDir::new("index-key-missing");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE seed(x); DROP TABLE seed;").unwrap();
    for sql in [
        "CREATE TABLE t(a, UNIQUE(x))",
        "CREATE TABLE t(a, PRIMARY KEY(x))",
    ] {
        same_error(&db, sql);
    }
    let rows = reference::query(&db, "SELECT count(*) FROM sqlite_schema").unwrap();
    assert_eq!(rows, [[Val::Int(0)]]);
}

/// The text value of `n` in column `a` of `SETUP`: `printf('%0300d', n)`, as
/// a literal, so that the equality is a key of the lookup.
fn key(n: u32) -> String {
    format!("'{n:0>300}'")
}

#[test]
fn a_lookup_reads_few_pages() {
    let dir = TempDir::new("lookup-pages");
    let db = dir.file("a.db");
    reference::exec(&db, SETUP).unwrap();
    Database::open(&db)
        .unwrap()
        .query("CREATE INDEX t_a ON t(a)")
        .unwrap();
    let mut database = Database::open(&db).unwrap();
    let before = database.pages_read();
    database
        .query(&format!("SELECT b FROM t WHERE a = {}", key(7)))
        .unwrap();
    let lookup = database.pages_read() - before;
    let before = database.pages_read();
    database.query("SELECT count(*) FROM t").unwrap();
    let scan = database.pages_read() - before;
    assert!(
        lookup * 20 < scan,
        "a lookup read {lookup} pages, a scan {scan}"
    );
    same(
        &db,
        &[&format!("SELECT b FROM t WHERE a = {} ORDER BY b", key(7))],
    );
}

#[test]
fn lookups_give_the_reference_rows() {
    let dir = TempDir::new("lookup-rows");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        &format!("{SETUP} CREATE INDEX t_a ON t(a); CREATE INDEX t_b ON t(b); CREATE INDEX t_ab ON t(b, a);"),
    )
    .unwrap();
    let queries = [
        format!("SELECT b FROM t WHERE a = {} ORDER BY b", key(7)),
        "SELECT b FROM t WHERE b = 5 ORDER BY b".to_string(),
        "SELECT a FROM t WHERE b = '5' ORDER BY a".to_string(),
        "SELECT count(*) FROM t WHERE b = 5.0".to_string(),
        format!("SELECT b FROM t WHERE a = {} AND b > 0 ORDER BY b", key(7)),
        "SELECT b FROM t WHERE a IS NULL ORDER BY b".to_string(),
        "SELECT b FROM t WHERE a = NULL".to_string(),
        "SELECT b FROM t WHERE a = 'nope'".to_string(),
        format!("SELECT * FROM t WHERE a = {} ORDER BY b LIMIT 1", key(2999)),
    ];
    same_all(&db, &queries);
}

#[test]
fn an_integer_column_converts_the_probe() {
    let dir = TempDir::new("lookup-affinity");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE u(x INTEGER, y);
         INSERT INTO u VALUES (3, 1), ('3', 2), (3.0, 3), ('abc', 4), (4, 5), (NULL, 6);
         CREATE INDEX u_x ON u(x);",
    )
    .unwrap();
    let queries = [
        "SELECT y FROM u WHERE x = 3 ORDER BY y",
        "SELECT y FROM u WHERE x = '3' ORDER BY y",
        "SELECT y FROM u WHERE x = 3.0 ORDER BY y",
        "SELECT y FROM u WHERE x = 'abc' ORDER BY y",
    ];
    same(&db, &queries);
}

#[test]
fn the_lookup_sees_the_rows_that_rsqlite_changed() {
    let dir = TempDir::new("lookup-changes");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        &format!("{SETUP} CREATE INDEX t_a ON t(a); CREATE UNIQUE INDEX t_b ON t(b);"),
    )
    .unwrap();
    Database::open(&db)
        .unwrap()
        .query(&format!(
            "INSERT INTO t VALUES ({}, 5000);
             UPDATE t SET a = {} WHERE b = 8;
             DELETE FROM t WHERE b = 9;",
            key(7),
            key(8)
        ))
        .unwrap();
    let queries = [
        format!("SELECT b FROM t WHERE a = {} ORDER BY b", key(7)),
        format!("SELECT b FROM t WHERE a = {} ORDER BY b", key(8)),
        "SELECT b FROM t WHERE b = 9 ORDER BY b".to_string(),
    ];
    same_all(&db, &queries);
    let result = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(result, [[Val::Text("ok".into())]]);
}
