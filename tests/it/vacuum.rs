//! `VACUUM`, compared with the reference program. Each test has two files
//! (see `write::Twins`): rsqlite vacuums one, and the reference program
//! vacuums the other.

use crate::reference::{self, TempDir, Val};
use crate::write::Twins;
use rsqlite::Database;

/// A table of 2000 rows, each with a text longer than a page, so each row has
/// overflow pages, two indexes, a view and a trigger. Rows are deleted, so the
/// file has free pages.
const BASE: &str = "PRAGMA page_size = 512; CREATE TABLE t(a TEXT, b); CREATE TABLE keep(x); \
    INSERT INTO keep VALUES (1), (2); \
    WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) \
    INSERT INTO t SELECT printf('%0600d', i), i FROM n; \
    CREATE INDEX t_a ON t(a); CREATE INDEX t_b ON t(b); \
    CREATE VIEW v AS SELECT x FROM keep; \
    CREATE TRIGGER g AFTER INSERT ON keep BEGIN SELECT 1; END;";

/// `BASE` and the deletion of most rows.
const SETUP: &str = "PRAGMA page_size = 512; CREATE TABLE t(a TEXT, b); CREATE TABLE keep(x); \
    INSERT INTO keep VALUES (1), (2); \
    WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) \
    INSERT INTO t SELECT printf('%0600d', i), i FROM n; \
    CREATE INDEX t_a ON t(a); CREATE INDEX t_b ON t(b); \
    CREATE VIEW v AS SELECT x FROM keep; \
    CREATE TRIGGER g AFTER INSERT ON keep BEGIN SELECT 1; END; \
    DELETE FROM t WHERE b > 100;";

#[test]
fn vacuum_matches_the_reference() {
    let twins = Twins::new("vacuum", SETUP);
    let size_before = std::fs::metadata(&twins.ours).unwrap().len();
    assert!(twins.step("VACUUM"));
    twins.compare(&["t", "keep"]);
    assert!(std::fs::metadata(&twins.ours).unwrap().len() < size_before);
    assert_eq!(
        reference::query(&twins.ours, "PRAGMA freelist_count;").unwrap(),
        vec![vec![Val::Int(0)]]
    );
    let sum = "SELECT count(*), sum(b) FROM t;";
    assert_eq!(
        reference::query(&twins.ours, sum).unwrap(),
        reference::query(&twins.theirs, sum).unwrap()
    );
}

#[test]
fn the_schema_rows_keep_their_rowids_and_objects() {
    let twins = Twins::new("vacuum-schema", SETUP);
    let schema = "SELECT rowid, type, name FROM sqlite_schema ORDER BY rowid;";
    let before = reference::query(&twins.ours, schema).unwrap();
    assert!(twins.step("VACUUM"));
    assert_eq!(reference::query(&twins.ours, schema).unwrap(), before);
    let objects = "SELECT count(*) FROM sqlite_schema WHERE type IN ('view', 'trigger');";
    assert_eq!(
        reference::query(&twins.ours, objects).unwrap(),
        vec![vec![Val::Int(2)]]
    );
}

#[test]
fn a_vacuum_is_idempotent() {
    let twins = Twins::new("vacuum-twice", SETUP);
    assert!(twins.step("VACUUM"));
    let first = std::fs::read(&twins.ours).unwrap();
    assert!(twins.step("VACUUM"));
    let second = std::fs::read(&twins.ours).unwrap();
    assert_eq!(first.len(), second.len());
    // The header changes on purpose (the schema cookie and the change
    // counter), so the bytes after it are compared.
    assert!(first[100..] == second[100..]);
}

#[test]
fn a_vacuumed_file_takes_new_rows() {
    let twins = Twins::new("vacuum-rows", SETUP);
    assert!(twins.step("VACUUM"));
    assert!(twins.step("INSERT INTO t VALUES ('new', 5000)"));
    assert!(twins.step("DELETE FROM t WHERE b = 7"));
    twins.compare(&["t", "keep"]);
}

#[test]
fn vacuum_in_a_transaction_is_an_error() {
    let twins = Twins::new("vacuum-tx", SETUP);
    let before = std::fs::read(&twins.ours).unwrap();
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    let error = db.query("VACUUM").unwrap_err().to_string();
    assert!(
        error.contains("cannot VACUUM from within a transaction"),
        "{error}"
    );
    let want = reference::exec(&twins.theirs, "BEGIN; VACUUM").unwrap_err();
    assert!(
        want.contains("cannot VACUUM from within a transaction"),
        "{want}"
    );
    db.query("ROLLBACK").unwrap();
    assert_eq!(std::fs::read(&twins.ours).unwrap(), before);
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
    let want = vec![vec![Val::Text("sqlite_autoindex_u_1".into())]];
    assert_eq!(reference::query(&twins.ours, indexes).unwrap(), want);
    assert_eq!(reference::query(&twins.theirs, indexes).unwrap(), want);
}

#[test]
fn a_database_that_rsqlite_cannot_rebuild_is_not_changed() {
    let cases = [
        (
            "vacuum-desc",
            "CREATE TABLE a(x); CREATE INDEX i ON a(x DESC); INSERT INTO a VALUES (1);",
            Some("an index that rsqlite cannot rebuild"),
        ),
        (
            "vacuum-without-rowid",
            "CREATE TABLE a(x PRIMARY KEY) WITHOUT ROWID;",
            None,
        ),
        (
            "vacuum-auto-vacuum",
            "PRAGMA auto_vacuum = FULL; CREATE TABLE a(x); INSERT INTO a VALUES (1);",
            Some("a change to a database with auto-vacuum"),
        ),
    ];
    for (name, setup, text) in cases {
        let dir = TempDir::new(name);
        let file = dir.file("a.db");
        reference::exec(&file, setup).unwrap();
        let before = std::fs::read(&file).unwrap();
        let error = Database::open(&file).unwrap().query("VACUUM").unwrap_err();
        match (error, text) {
            (rsqlite::Error::Unsupported(got), Some(want)) => assert_eq!(got, want),
            (rsqlite::Error::Unsupported(_), None) => {}
            (other, _) => panic!("{name}: {other}"),
        }
        assert_eq!(std::fs::read(&file).unwrap(), before, "{name}");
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
fn vacuum_keeps_a_table_with_overflow_rows_and_a_reference_file() {
    let twins = Twins::new("vacuum-overflow", BASE);
    assert!(twins.step("VACUUM"));
    twins.compare(&["t", "keep"]);
}
