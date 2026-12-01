//! `PRAGMA journal_mode` on rsqlite, checked with the reference program. A
//! switch to WAL mode and back gives a database file that the reference
//! program reads with the same rows, and `PRAGMA integrity_check` gives `ok`.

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

fn text(value: &str) -> Val {
    Val::Text(value.to_string())
}

/// The rows of `sql` on an open database, as harness values.
fn rows_of(database: &mut Database, sql: &str) -> Vec<Vec<Val>> {
    let result = database.query(sql).unwrap();
    result
        .rows
        .iter()
        .map(|row| row.iter().map(reference::to_val).collect())
        .collect()
}

#[test]
fn a_mode_change_in_a_transaction_is_refused_and_a_no_op_is_not() {
    let dir = TempDir::new("pragma-local-transaction");
    let mut database = Database::open(dir.file("a.db")).unwrap();
    database.query("PRAGMA journal_mode = wal").unwrap();
    let err = database
        .query("BEGIN; PRAGMA journal_mode = delete")
        .expect_err("an error");
    assert_eq!(
        err.to_string(),
        "cannot change out of wal mode from within a transaction"
    );
    database.query("ROLLBACK").unwrap();
    assert_eq!(
        rows_of(&mut database, "PRAGMA journal_mode"),
        vec![vec![text("wal")]]
    );

    database.query("PRAGMA journal_mode = delete").unwrap();
    let err = database
        .query("BEGIN; PRAGMA journal_mode = wal")
        .expect_err("an error");
    assert_eq!(
        err.to_string(),
        "cannot change into wal mode from within a transaction"
    );
    database.query("ROLLBACK").unwrap();
    assert_eq!(
        rows_of(&mut database, "BEGIN; PRAGMA journal_mode = delete"),
        vec![vec![text("delete")]]
    );
    database.query("ROLLBACK").unwrap();
}

#[test]
fn the_mode_is_read_and_an_unknown_value_changes_nothing() {
    let dir = TempDir::new("pragma-unknown-value");
    let mut database = Database::open(dir.file("a.db")).unwrap();
    assert_eq!(
        rows_of(&mut database, "PRAGMA journal_mode"),
        vec![vec![text("delete")]]
    );
    assert_eq!(
        rows_of(&mut database, "PRAGMA journal_mode = foo"),
        vec![vec![text("delete")]]
    );
}

#[test]
fn reading_the_mode() {
    let dir = TempDir::new("pragma-reading-mode");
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

    let wal = setup(&dir, "CREATE TABLE u(a);");
    assert_eq!(
        rsqlite_rows(&wal, "PRAGMA journal_mode"),
        vec![vec![text("wal")]]
    );
    assert_eq!(
        reference::query(&wal, "PRAGMA journal_mode;").unwrap(),
        vec![vec![text("wal")]]
    );
}

#[test]
fn switch_a_new_database_to_wal() {
    let dir = TempDir::new("pragma-new-wal");
    let db = dir.file("a.db");
    let mut database = Database::open(&db).unwrap();
    let result = database.query("PRAGMA journal_mode = wal").unwrap();
    let rows: Vec<Vec<Val>> = result
        .rows
        .iter()
        .map(|row| row.iter().map(reference::to_val).collect())
        .collect();
    assert_eq!(rows, vec![vec![text("wal")]]);
    let bytes = std::fs::read(&db).unwrap();
    assert_eq!((bytes[18], bytes[19]), (2, 2));

    database
        .query("CREATE TABLE t(a); INSERT INTO t VALUES (1), (2)")
        .unwrap();
    drop(database);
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
    let dir = TempDir::new("pragma-existing-wal");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (3);",
    )
    .unwrap();
    let mut database = Database::open(&db).unwrap();
    database.query("PRAGMA journal_mode = wal").unwrap();
    database.query("INSERT INTO t VALUES (4)").unwrap();
    drop(database);
    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, "SELECT a FROM t ORDER BY a;").unwrap(),
        vec![
            vec![Val::Int(1)],
            vec![Val::Int(2)],
            vec![Val::Int(3)],
            vec![Val::Int(4)]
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
    let dir = TempDir::new("pragma-back-delete");
    let db = setup(&dir, "CREATE TABLE t(a); INSERT INTO t VALUES (5);");
    let mut database = Database::open(&db).unwrap();
    let result = database.query("PRAGMA journal_mode = delete").unwrap();
    let rows: Vec<Vec<Val>> = result
        .rows
        .iter()
        .map(|row| row.iter().map(reference::to_val).collect())
        .collect();
    assert_eq!(rows, vec![vec![text("delete")]]);
    drop(database);
    let bytes = std::fs::read(&db).unwrap();
    assert_eq!((bytes[18], bytes[19]), (1, 1));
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
fn leaving_wal_with_frames_is_an_error() {
    let dir = TempDir::new("pragma-frames");
    let db = setup(&dir, "CREATE TABLE t(a);");
    let mut database = Database::open(&db).unwrap();
    database.query("INSERT INTO t VALUES (7)").unwrap();
    let err = database
        .query("PRAGMA journal_mode = delete")
        .expect_err("an error");
    assert!(
        err.to_string()
            .contains("leave WAL mode with frames in the WAL"),
        "{err}"
    );
    let mode = database.query("PRAGMA journal_mode").unwrap();
    let mode: Vec<Vec<Val>> = mode
        .rows
        .iter()
        .map(|row| row.iter().map(reference::to_val).collect())
        .collect();
    assert_eq!(mode, vec![vec![text("wal")]]);
    let data = database.query("SELECT a FROM t").unwrap();
    let data: Vec<Vec<Val>> = data
        .rows
        .iter()
        .map(|row| row.iter().map(reference::to_val).collect())
        .collect();
    assert_eq!(data, vec![vec![Val::Int(7)]]);
}

#[test]
fn other_modes_are_unsupported() {
    let dir = TempDir::new("pragma-unsupported");
    let mut database = Database::open(dir.file("a.db")).unwrap();
    for mode in ["truncate", "persist", "memory", "off"] {
        let err = database
            .query(&format!("PRAGMA journal_mode = {mode}"))
            .expect_err("an error");
        assert!(err.to_string().starts_with("unsupported"), "{err}");
    }
    let err = database.query("PRAGMA user_version").expect_err("an error");
    assert_eq!(err.to_string(), "unsupported: PRAGMA user_version");
}

#[test]
fn a_mode_change_in_a_transaction_is_an_error() {
    let dir = TempDir::new("pragma-transaction");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE t(a);").unwrap();
    let mut database = Database::open(&db).unwrap();
    let err = database
        .query("BEGIN; PRAGMA journal_mode = wal")
        .expect_err("an error");
    drop(database);
    let copy = copy_pair(&dir);
    let reference_error = reference::run_script(&copy, "BEGIN;\nPRAGMA journal_mode=wal;\n")
        .expect_err("the reference program gives an error");
    assert!(
        reference_error.contains(&err.to_string()),
        "rsqlite: {err}; reference: {reference_error}"
    );
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA journal_mode"),
        vec![vec![text("delete")]]
    );
}
