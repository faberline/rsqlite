//! Checkpoints in WAL mode, checked with the reference program. A checkpoint
//! copies the WAL to the database file. The reference program then reads the
//! database file alone, and it must see the same rows.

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

/// A copy of the pair `a.db` and `a.db-wal` as they are now.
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

/// The rows of `sql` on an open connection, as harness values.
fn rows_of(database: &mut Database, sql: &str) -> Vec<Vec<Val>> {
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

#[test]
fn the_database_file_alone_has_the_rows_after_a_checkpoint() {
    let dir = TempDir::new("wal-checkpoint-alone");
    let db = setup(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('one'), ('two'), ('three');",
    );
    {
        let mut database = Database::open(&db).unwrap();
        database
            .query("INSERT INTO t(a) VALUES ('four'), ('five')")
            .unwrap();
        database
            .query("UPDATE t SET a = 'uno' WHERE id = 1")
            .unwrap();
        database.query("PRAGMA wal_checkpoint").unwrap();
    }
    // The copy has the database file only: the checkpoint must hold the rows.
    let copy = dir.file("copy.db");
    std::fs::copy(&db, &copy).unwrap();
    let _ = std::fs::remove_file(wal_of(&copy));
    let sql = "SELECT id, a FROM t ORDER BY id";
    assert_eq!(
        rsqlite_rows(&db, sql),
        reference::query(&copy, &format!("{sql};")).unwrap()
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
}

#[test]
fn wal_checkpoint_rows() {
    let dir = TempDir::new("wal-checkpoint-rows");
    let db = setup(&dir, "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);");
    let mut database = Database::open(&db).unwrap();
    database.query("INSERT INTO t(a) VALUES ('x')").unwrap();
    // The reference keeps the frames after a PASSIVE checkpoint, so the second
    // call on the same connection gives the same count.
    let copy = copy_pair(&dir);
    let reference_rows =
        reference::query(&copy, "PRAGMA wal_checkpoint;\nPRAGMA wal_checkpoint;").unwrap();
    let Val::Int(n) = reference_rows[0][1] else {
        panic!("the reference gives no frame count: {reference_rows:?}");
    };
    assert!(n >= 2, "{n}");
    let want = vec![vec![Val::Int(0), Val::Int(n), Val::Int(n)]; 2];
    assert_eq!(reference_rows, want);

    assert_eq!(
        rows_of(&mut database, "PRAGMA wal_checkpoint"),
        vec![vec![Val::Int(0), Val::Int(n), Val::Int(n)]]
    );
    assert_eq!(
        rows_of(&mut database, "PRAGMA wal_checkpoint"),
        vec![vec![Val::Int(0), Val::Int(n), Val::Int(n)]]
    );
}

#[test]
fn wal_checkpoint_modes() {
    let dir = TempDir::new("wal-checkpoint-modes");
    let db = setup(&dir, "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);");
    for mode in [
        "(PASSIVE)",
        "(FULL)",
        "(RESTART)",
        "(TRUNCATE)",
        " = truncate",
    ] {
        let mut database = Database::open(&db).unwrap();
        database.query("INSERT INTO t(a) VALUES ('m')").unwrap();
        // The copy holds the same WAL as rsqlite left it, so the reference
        // checkpoints the same frames.
        let copy = copy_pair(&dir);
        let sql = format!("PRAGMA wal_checkpoint{mode}");
        let want = reference::query(&copy, &format!("{sql};")).unwrap();
        assert_eq!(rows_of(&mut database, &sql), want, "{sql}");
    }
    let err = Database::open(&db)
        .unwrap()
        .query("PRAGMA wal_checkpoint(BOGUS)")
        .unwrap_err();
    assert!(err.to_string().starts_with("unsupported"), "{err}");
}

#[test]
fn a_database_not_in_wal_mode_gives_minus_one() {
    let dir = TempDir::new("wal-checkpoint-delete");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('one');",
    )
    .unwrap();
    let before = std::fs::read(&db).unwrap();
    assert_eq!((before[18], before[19]), (1, 1));
    let copy = copy_pair(&dir);
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA wal_checkpoint"),
        reference::query(&copy, "PRAGMA wal_checkpoint;").unwrap()
    );
    assert_eq!(
        rsqlite_rows(&db, "PRAGMA wal_checkpoint"),
        vec![vec![Val::Int(0), Val::Int(-1), Val::Int(-1)]]
    );
    assert_eq!(std::fs::read(&db).unwrap(), before);
}

#[test]
fn an_automatic_checkpoint_after_1000_frames() {
    let dir = TempDir::new("wal-checkpoint-auto");
    let db = setup(&dir, "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);");
    let mut database = Database::open(&db).unwrap();
    for i in 0..600 {
        database
            .query(&format!("INSERT INTO t(a) VALUES ('row {i}')"))
            .unwrap();
    }
    // The page size is the big-endian u16 at bytes 16 and 17 of the header.
    let header = std::fs::read(&db).unwrap();
    let page_size = u64::from(u16::from_be_bytes([header[16], header[17]]));
    let wal_len = std::fs::metadata(wal_of(&db)).map_or(0, |m| m.len());
    // Each commit has two frames. The commit that makes 1000 frames copies
    // them, and the next one starts at the first frame again. The file keeps
    // its size, as in the reference.
    assert_eq!(wal_len, 32 + 1000 * (24 + page_size));

    let copy = copy_pair(&dir);
    let sql = "SELECT id, a FROM t ORDER BY id";
    let rows = reference::query(&copy, &format!("{sql};")).unwrap();
    assert_eq!(rows.len(), 600);
    assert_eq!(rows, rsqlite_rows(&db, sql));
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
}

#[test]
fn a_write_after_a_checkpoint_is_read_by_the_reference() {
    let dir = TempDir::new("wal-checkpoint-after");
    let db = setup(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('before');",
    );
    let mut database = Database::open(&db).unwrap();
    database.query("PRAGMA wal_checkpoint").unwrap();
    database.query("INSERT INTO t(a) VALUES ('after')").unwrap();
    let copy = copy_pair(&dir);
    let sql = "SELECT id, a FROM t ORDER BY id";
    assert_eq!(
        rsqlite_rows(&db, sql),
        reference::query(&copy, &format!("{sql};")).unwrap()
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
}

/// The checkpoint pragma with rsqlite alone: it needs no reference program.
#[test]
fn wal_checkpoint_without_the_reference() {
    let dir = TempDir::new("wal-checkpoint-alone-rsqlite");
    let db = dir.file("a.db");
    let mut database = Database::open(&db).unwrap();
    let row = |a: i64, b: i64, c: i64| vec![vec![Val::Int(a), Val::Int(b), Val::Int(c)]];
    let rows = |database: &mut Database, sql: &str| {
        let result = database.query(sql).unwrap();
        result
            .rows
            .iter()
            .map(|r| r.iter().map(reference::to_val).collect::<Vec<Val>>())
            .collect::<Vec<Vec<Val>>>()
    };
    // A database in the rollback-journal mode has no frames.
    assert_eq!(rows(&mut database, "PRAGMA wal_checkpoint"), row(0, -1, -1));
    assert_eq!(
        rows(&mut database, "PRAGMA journal_mode = wal"),
        vec![vec![text("wal")]]
    );
    database
        .query("CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT)")
        .unwrap();
    database.query("INSERT INTO t(a) VALUES ('x')").unwrap();
    let Val::Int(n) = rows(&mut database, "PRAGMA wal_checkpoint")[0][1] else {
        panic!("no frame count");
    };
    assert!(n >= 2, "{n}");
    // The same connection repeats the count until a commit or TRUNCATE.
    assert_eq!(rows(&mut database, "PRAGMA wal_checkpoint"), row(0, n, n));
    assert_eq!(
        rows(&mut database, "PRAGMA wal_checkpoint(passive)"),
        row(0, n, n)
    );
    assert_eq!(
        rows(&mut database, "PRAGMA wal_checkpoint(truncate)"),
        row(0, 0, 0)
    );
    assert_eq!(rows(&mut database, "PRAGMA wal_checkpoint"), row(0, 0, 0));
    let err = database.query("PRAGMA wal_checkpoint(BOGUS)").unwrap_err();
    assert!(err.to_string().starts_with("unsupported"), "{err}");
    drop(database);
    let mut database = Database::open(&db).unwrap();
    assert_eq!(
        rows(&mut database, "SELECT a FROM t"),
        vec![vec![text("x")]]
    );
}

#[test]
fn a_checkpoint_after_a_read_in_a_transaction_of_a_rollback_journal_is_an_error() {
    let dir = TempDir::new("wal-checkpoint-delete");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE t(a); INSERT INTO t VALUES (1);").unwrap();
    let script = "BEGIN; SELECT a FROM t; PRAGMA wal_checkpoint;";
    let error = reference::run_script(&db, script).unwrap_err();
    assert!(error.contains("database table is locked"), "{error}");
    let mut database = Database::open(&db).unwrap();
    database.query("BEGIN").unwrap();
    database.query("SELECT a FROM t").unwrap();
    let error = database.query("PRAGMA wal_checkpoint").unwrap_err();
    assert!(
        error.to_string().contains("database table is locked"),
        "{error}"
    );
}
