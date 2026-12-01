//! `VACUUM`, compared with the reference program. Each test has two files
//! (see `write::Twins`): rsqlite runs `VACUUM` on one, and the reference
//! program runs it on the other.

use crate::reference::{self, TempDir, Val};
use crate::write::{check, Twins};
use rsqlite::{Database, Error};

/// The file of `drop.rs`, with a view and a trigger, and 100 rows left.
const SETUP: &str = "PRAGMA page_size = 512; CREATE TABLE t(a TEXT, b); CREATE TABLE keep(x); \
    INSERT INTO keep VALUES (1), (2); \
    WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) \
    INSERT INTO t SELECT printf('%0600d', i), i FROM n; \
    CREATE INDEX t_a ON t(a); CREATE INDEX t_b ON t(b); \
    CREATE VIEW v AS SELECT x FROM keep; \
    CREATE TRIGGER g AFTER INSERT ON keep BEGIN SELECT 1; END; \
    DELETE FROM t WHERE b > 100;";

fn file_size(db: &std::path::Path) -> u64 {
    std::fs::metadata(db).unwrap().len()
}

#[test]
fn vacuum_matches_the_reference() {
    let twins = Twins::new("vacuum", SETUP);
    let size_before = file_size(&twins.ours);
    assert!(twins.step("VACUUM"));
    twins.compare(&["t", "keep"]);
    assert!(file_size(&twins.ours) < size_before);
    assert_eq!(
        reference::query(&twins.ours, "PRAGMA freelist_count;").unwrap(),
        [[Val::Int(0)]]
    );
    let count = "SELECT count(*), sum(b) FROM t;";
    assert_eq!(
        reference::query(&twins.ours, count).unwrap(),
        reference::query(&twins.theirs, count).unwrap()
    );
}

#[test]
fn the_schema_rows_keep_their_rowids_and_objects() {
    let twins = Twins::new("vacuum-schema", SETUP);
    let rows = "SELECT rowid, type, name FROM sqlite_schema ORDER BY rowid;";
    let before = reference::query(&twins.ours, rows).unwrap();
    assert!(twins.step("VACUUM"));
    assert_eq!(reference::query(&twins.ours, rows).unwrap(), before);
    let objects = "SELECT count(*) FROM sqlite_schema WHERE type IN ('view', 'trigger');";
    assert_eq!(
        reference::query(&twins.ours, objects).unwrap(),
        [[Val::Int(2)]]
    );
}

#[test]
fn a_vacuum_is_idempotent() {
    let twins = Twins::new("vacuum-twice", SETUP);
    assert!(twins.step("VACUUM"));
    let first = std::fs::read(&twins.ours).unwrap();
    assert!(twins.step("VACUUM"));
    let second = std::fs::read(&twins.ours).unwrap();
    // The file header holds the schema cookie and the change counter, which
    // each VACUUM changes. The pages must be the same.
    assert_eq!(second.len(), first.len());
    assert_eq!(second[100..], first[100..]);
}

#[test]
fn a_vacuumed_file_takes_new_rows() {
    let twins = Twins::new("vacuum-write", SETUP);
    assert!(twins.step("VACUUM"));
    assert!(twins.step("INSERT INTO t VALUES ('new', 5000)"));
    assert!(twins.step("DELETE FROM t WHERE b = 7"));
    twins.compare(&["t", "keep"]);
}

#[test]
fn vacuum_in_a_transaction_is_an_error() {
    let twins = Twins::new("vacuum-tx", SETUP);
    let before = std::fs::read(&twins.ours).unwrap();
    let message = "cannot VACUUM from within a transaction";
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    let err = db.query("VACUUM").unwrap_err();
    assert_eq!(err.to_string(), message);
    db.query("ROLLBACK").unwrap();
    assert_eq!(std::fs::read(&twins.ours).unwrap(), before);
    let reference = reference::exec(&twins.theirs, "BEGIN; VACUUM;").unwrap_err();
    assert!(reference.contains(message), "{reference}");
}

#[test]
fn an_automatic_index_is_kept() {
    let twins = Twins::new(
        "vacuum-auto",
        "CREATE TABLE u(x UNIQUE, y); INSERT INTO u VALUES (1, 2), (3, 4); \
         CREATE TABLE d(z); INSERT INTO d VALUES (1); DROP TABLE d;",
    );
    assert!(twins.step("VACUUM"));
    twins.compare(&["u"]);
    let indexes = "SELECT name FROM sqlite_schema WHERE type = 'index';";
    let want = [[Val::Text("sqlite_autoindex_u_1".into())]];
    assert_eq!(reference::query(&twins.ours, indexes).unwrap(), want);
    assert_eq!(reference::query(&twins.theirs, indexes).unwrap(), want);
}

#[test]
fn a_database_that_rsqlite_cannot_rebuild_is_not_changed() {
    let cases = [
        (
            "CREATE TABLE a(x); CREATE INDEX i ON a(x DESC); INSERT INTO a VALUES (1);",
            Some("an index that rsqlite cannot rebuild"),
        ),
        ("CREATE TABLE a(x PRIMARY KEY) WITHOUT ROWID;", None),
        (
            "PRAGMA auto_vacuum = FULL; CREATE TABLE a(x); INSERT INTO a VALUES (1);",
            Some("a change to a database with auto-vacuum"),
        ),
    ];
    for (setup, message) in cases {
        let dir = TempDir::new("vacuum-refused");
        let db = dir.file("a.db");
        reference::exec(&db, setup).unwrap();
        let before = std::fs::read(&db).unwrap();
        let err = Database::open(&db).unwrap().query("VACUUM").unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{setup}: {err}");
        if let Some(message) = message {
            assert!(err.to_string().contains(message), "{setup}: {err}");
        }
        assert_eq!(std::fs::read(&db).unwrap(), before, "{setup}");
    }
}

#[test]
fn an_empty_database_stays_empty() {
    let dir = TempDir::new("vacuum-empty");
    let db = dir.file("a.db");
    Database::open(&db).unwrap().query("VACUUM").unwrap();
    assert!(!db.exists());
}

#[test]
fn vacuum_keeps_the_overflow_rows_of_a_table() {
    let twins = Twins::new(
        "vacuum-overflow",
        "PRAGMA page_size = 512; CREATE TABLE t(a TEXT, b); CREATE TABLE keep(x); \
         INSERT INTO keep VALUES (1), (2); \
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) \
         INSERT INTO t SELECT printf('%0600d', i), i FROM n; \
         CREATE INDEX t_a ON t(a); CREATE INDEX t_b ON t(b);",
    );
    assert!(twins.step("VACUUM"));
    twins.compare(&["t", "keep"]);
    check(&twins.ours);
}
