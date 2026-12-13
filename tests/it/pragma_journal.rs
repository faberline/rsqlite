//! `PRAGMA journal_mode`, checked with the reference program. Each file that
//! rsqlite changed is read again by the reference program on a copy of the
//! pair of files: it must hold the same rows and pass `PRAGMA integrity_check`.

use crate::reference::{self, TempDir, Val};
use rsqlite::Database;
use std::path::{Path, PathBuf};

/// The WAL file of a database file.
fn wal_of(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}-wal", db.display()))
}

/// Run `script` with the reference program on `a.db` in WAL mode. The
/// session ends, so the reference program checkpoints the WAL and removes it.
fn setup(dir: &TempDir, script: &str) -> PathBuf {
    let db = dir.file("a.db");
    let session = format!("PRAGMA journal_mode=WAL;\n{script}\n");
    if let Err(e) = reference::run_script(&db, &session) {
        panic!("the reference program failed: {e}");
    }
    let header = std::fs::read(&db).unwrap();
    assert_eq!((header[18], header[19]), (2, 2));
    assert!(!wal_of(&db).exists());
    db
}

/// Run `script` with the reference program on `a.db` in the rollback-journal
/// mode, and check that the header says so.
fn setup_delete(dir: &TempDir, script: &str) -> PathBuf {
    let db = dir.file("a.db");
    if let Err(e) = reference::run_script(&db, script) {
        panic!("the reference program failed: {e}");
    }
    let header = std::fs::read(&db).unwrap();
    assert_eq!((header[18], header[19]), (1, 1));
    db
}

/// A copy of the pair `a.db` and `a.db-wal` as they are now. The reference
/// program removes the WAL of a copy when it closes, so each check copies
/// the pair again.
fn copy_pair(dir: &TempDir) -> PathBuf {
    let src = dir.file("a.db");
    let copy = dir.file("copy.db");
    std::fs::copy(&src, &copy).unwrap();
    let (src_wal, copy_wal) = (wal_of(&src), wal_of(&copy));
    if src_wal.exists() {
        std::fs::copy(&src_wal, &copy_wal).unwrap();
    } else {
        let _ = std::fs::remove_file(&copy_wal);
    }
    copy
}

/// The rows of `sql` on rsqlite, as harness values.
fn rsqlite_rows(db: &Path, sql: &str) -> Vec<Vec<Val>> {
    let mut database = Database::open(db).unwrap();
    let result = database.query(sql).unwrap();
    result
        .rows
        .iter()
        .map(|row| row.iter().map(reference::to_val).collect())
        .collect()
}

/// The error text of `sql` on rsqlite. The statement must fail.
fn rsqlite_error(db: &Path, sql: &str) -> String {
    let mut database = Database::open(db).unwrap();
    match database.query(sql) {
        Ok(result) => panic!("`{sql}` should fail, but gave {:?}", result.rows),
        Err(error) => error.to_string(),
    }
}

fn text(value: &str) -> Val {
    Val::Text(value.to_string())
}

#[test]
fn reading_the_mode() {
    let dir = TempDir::new("pragma-journal-read");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE t(a);").unwrap();
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode"),
        vec![vec![text("delete")]]
    );
    assert_eq!(
        reference::query(&db, "PRAGMA journal_mode;").unwrap(),
        vec![vec![text("delete")]]
    );

    let dir = TempDir::new("pragma-journal-read-wal");
    let db = setup(&dir, "CREATE TABLE t(a);");
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode"),
        vec![vec![text("wal")]]
    );
    assert_eq!(
        reference::query(&db, "PRAGMA journal_mode;").unwrap(),
        vec![vec![text("wal")]]
    );
}

#[test]
fn switch_a_new_database_to_wal() {
    let dir = TempDir::new("pragma-journal-new");
    let db = dir.file("a.db");
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode = wal"),
        vec![vec![text("wal")]]
    );
    let header = std::fs::read(&db).unwrap();
    assert_eq!((header[18], header[19]), (2, 2));

    rsqlite_rows(&db, "CREATE TABLE t(a); INSERT INTO t VALUES (1), (2);");
    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, "SELECT a FROM t ORDER BY a;").unwrap(),
        vec![vec![Val::Int(1)], vec![Val::Int(2)]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
}

#[test]
fn switch_an_existing_database_to_wal_and_write() {
    let dir = TempDir::new("pragma-journal-existing");
    let db = setup_delete(
        &dir,
        "CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (3);",
    );
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode=wal"),
        vec![vec![text("wal")]]
    );
    rsqlite_rows(&db, "INSERT INTO t VALUES (4);");

    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, "SELECT a FROM t ORDER BY a;").unwrap(),
        vec![
            vec![Val::Int(1)],
            vec![Val::Int(2)],
            vec![Val::Int(3)],
            vec![Val::Int(4)],
        ]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA journal_mode;").unwrap(),
        vec![vec![text("wal")]]
    );
}

#[test]
fn switch_back_to_delete_when_the_wal_is_empty() {
    let dir = TempDir::new("pragma-journal-back");
    let db = setup(&dir, "CREATE TABLE t(a); INSERT INTO t VALUES (5);");
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode = delete"),
        vec![vec![text("delete")]]
    );
    let header = std::fs::read(&db).unwrap();
    assert_eq!((header[18], header[19]), (1, 1));

    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, "SELECT a FROM t;").unwrap(),
        vec![vec![Val::Int(5)]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA journal_mode;").unwrap(),
        vec![vec![text("delete")]]
    );
}

#[test]
fn leaving_wal_with_frames_copies_them() {
    let dir = TempDir::new("pragma-journal-frames");
    let db = setup(&dir, "CREATE TABLE t(a);");
    let mut database = Database::open(&db).unwrap();
    database.query("INSERT INTO t VALUES (7)").unwrap();
    // rsqlite wrote a row into the WAL, and the reference program reads it.
    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, "SELECT a FROM t;").unwrap(),
        vec![vec![Val::Int(7)]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA journal_mode;").unwrap(),
        vec![vec![text("wal")]]
    );

    let result = database.query("PRAGMA journal_mode = delete").unwrap();
    assert_eq!(result.rows, [[rsqlite::Value::Text("delete".into())]]);
    assert!(!wal_of(&db).exists());
    drop(database);
    assert_eq!(
        rsqlite_rows(&db, "SELECT a FROM t"),
        vec![vec![Val::Int(7)]]
    );
    let sql = "SELECT a FROM t; PRAGMA integrity_check; PRAGMA journal_mode;";
    assert_eq!(
        reference::query(&db, sql).unwrap(),
        vec![vec![Val::Int(7)], vec![text("ok")], vec![text("delete")]]
    );
}

#[test]
fn a_mode_change_in_a_transaction_is_refused_and_a_no_op_is_not() {
    let dir = TempDir::new("pragma-journal-txn");
    let db = dir.file("a.db");
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode = wal"),
        vec![vec![text("wal")]]
    );

    // Out of WAL mode inside a transaction: refused, and the mode stays.
    let mut database = Database::open(&db).unwrap();
    let error = database
        .query("BEGIN; PRAGMA journal_mode = delete")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("cannot change out of wal mode from within a transaction"),
        "{error}"
    );
    database.query("ROLLBACK").unwrap();

    // The same mode inside a transaction is not an error.
    let result = database
        .query("BEGIN; PRAGMA journal_mode = wal; ROLLBACK")
        .unwrap();
    assert_eq!(result.rows, vec![vec![rsqlite::Value::Text("wal".into())]]);
    drop(database);

    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode = delete"),
        vec![vec![text("delete")]]
    );
    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA journal_mode;").unwrap(),
        vec![vec![text("delete")]]
    );
}

#[test]
fn a_mode_change_into_wal_in_a_transaction_is_an_error() {
    let dir = TempDir::new("pragma-journal-into");
    let db = setup_delete(&dir, "CREATE TABLE t(a);");
    let message = "cannot change into wal mode from within a transaction";
    let error = rsqlite_error(&db, "BEGIN; PRAGMA journal_mode = wal");
    assert!(error.contains(message), "{error}");

    // The reference program gives the same error for the same script.
    let copy = copy_pair(&dir);
    let error = reference::run_script(&copy, "BEGIN;\nPRAGMA journal_mode=wal;\n").unwrap_err();
    assert!(error.contains(message), "{error}");
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode"),
        vec![vec![text("delete")]]
    );
}

#[test]
fn a_switch_out_of_wal_in_a_transaction_is_an_error_like_the_reference() {
    let dir = TempDir::new("pragma-journal-out");
    let db = setup(&dir, "CREATE TABLE t(a);");
    let message = "cannot change out of wal mode from within a transaction";
    let error = rsqlite_error(&db, "BEGIN; PRAGMA journal_mode = delete");
    assert!(error.contains(message), "{error}");
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode"),
        vec![vec![text("wal")]]
    );

    let copy = copy_pair(&dir);
    let error = reference::run_script(&copy, "BEGIN;\nPRAGMA journal_mode=delete;\n").unwrap_err();
    assert!(error.contains(message), "{error}");
}

#[test]
fn other_modes_and_pragmas_are_unsupported() {
    let dir = TempDir::new("pragma-journal-other");
    let db = dir.file("a.db");
    for mode in ["truncate", "persist", "memory", "off"] {
        let error = rsqlite_error(&db, &format!("PRAGMA journal_mode = {mode}"));
        assert!(error.starts_with("unsupported"), "{mode}: {error}");
    }
    let error = rsqlite_error(&db, "PRAGMA user_version");
    assert!(error.starts_with("unsupported"), "{error}");
    assert!(error.contains("PRAGMA user_version"), "{error}");
}

#[test]
fn an_unknown_mode_keeps_the_current_mode() {
    let dir = TempDir::new("pragma-journal-unknown");
    let db = dir.file("a.db");
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode = bogus"),
        vec![vec![text("delete")]]
    );
}
