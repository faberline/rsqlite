//! Writes to a database in WAL mode, checked with the reference program. The
//! change of rsqlite appends frames to the `-wal` file, and the reference
//! program reads a copy of the pair of files and must see the same rows.

use crate::reference::{self, TempDir, Val};
use rsqlite::Database;
use std::path::{Path, PathBuf};

/// The WAL file of a database file.
fn wal_of(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}-wal", db.display()))
}

/// Run `script` with the reference program on `a.db` in WAL mode. The
/// session ends, so the reference program checkpoints the WAL and removes it.
/// The database keeps WAL mode: bytes 18 and 19 of its header are 2.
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

#[test]
fn each_statement_is_read_by_the_reference() {
    let dir = TempDir::new("wal-write-each");
    let db = setup(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('one'), ('two'), ('three');",
    );
    let sql = "SELECT id, a FROM t ORDER BY id";
    // The flag says whether table `u` exists after the statement.
    let statements = [
        ("INSERT INTO t(a) VALUES ('x')", false),
        ("UPDATE t SET a = 'u' WHERE id = 1", false),
        ("DELETE FROM t WHERE id = 2", false),
        ("CREATE TABLE u(b)", true),
        ("INSERT INTO u VALUES (1)", true),
    ];
    for (statement, has_u) in statements {
        // It stays open, so the copy has the frames in its WAL.
        let mut database = Database::open(&db).unwrap();
        database.query(statement).unwrap();
        assert!(std::fs::metadata(wal_of(&db)).unwrap().len() > 0);
        let copy = copy_pair(&dir);
        assert_eq!(
            rsqlite_rows(&db, sql),
            reference::query(&copy, &format!("{sql};")).unwrap(),
            "{statement}"
        );
        if has_u {
            let sql_u = "SELECT b FROM u ORDER BY rowid";
            assert_eq!(
                rsqlite_rows(&db, sql_u),
                reference::query(&copy, &format!("{sql_u};")).unwrap(),
                "{statement}"
            );
        }
        assert_eq!(
            reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
            vec![vec![text("ok")]],
            "{statement}"
        );
    }
}

#[test]
fn the_database_file_does_not_change_and_the_shm_file_has_the_index() {
    let dir = TempDir::new("wal-write-shm");
    let db = setup(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('kept');",
    );
    let shm = PathBuf::from(format!("{}-shm", db.display()));
    std::fs::write(&shm, b"x").unwrap();
    let db_before = std::fs::read(&db).unwrap();

    let mut database = Database::open(&db).unwrap();
    database.query("INSERT INTO t(a) VALUES ('new')").unwrap();

    assert_eq!(std::fs::read(&db).unwrap(), db_before);
    // The old byte of the file is gone: two equal copies of a header.
    let index = std::fs::read(&shm).unwrap();
    assert_eq!(index.len(), 32768);
    assert_eq!(index[..48], index[48..96]);
    assert_ne!(index[..48], [0; 48]);
    // rsqlite makes 4096-byte pages, so a frame is 24 + 4096 bytes.
    let page_size = u64::from(u16::from_be_bytes([db_before[16], db_before[17]]));
    let wal_len = std::fs::metadata(wal_of(&db)).unwrap().len();
    assert_eq!((wal_len - 32) % (24 + page_size), 0);

    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, "SELECT a FROM t ORDER BY id;").unwrap(),
        vec![vec![text("kept")], vec![text("new")]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
}

#[test]
fn a_rollback_and_a_transaction() {
    let dir = TempDir::new("wal-write-tx");
    let db = setup(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('kept');",
    );
    let sql = "SELECT a FROM t ORDER BY id;";
    // One connection holds the transaction across the statements.
    let mut database = Database::open(&db).unwrap();
    let wal_len = || std::fs::metadata(wal_of(&db)).map_or(0, |m| m.len());
    let wal_at_start = wal_len();
    database.query("BEGIN").unwrap();
    database.query("INSERT INTO t(a) VALUES ('gone')").unwrap();
    database.query("ROLLBACK").unwrap();
    // A rollback writes nothing to the WAL file.
    assert_eq!(wal_len(), wal_at_start);
    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, sql).unwrap(),
        vec![vec![text("kept")]]
    );
    let frame = 24 + 4096;
    let before = wal_len();

    database.query("BEGIN").unwrap();
    database.query("INSERT INTO t(a) VALUES ('p')").unwrap();
    database.query("INSERT INTO t(a) VALUES ('q')").unwrap();
    database.query("COMMIT").unwrap();
    let after = std::fs::metadata(wal_of(&db)).unwrap().len();
    // The commit writes at least the first page and the table page.
    assert!(after - before >= 2 * frame, "{before} -> {after}");
    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, sql).unwrap(),
        vec![vec![text("kept")], vec![text("p")], vec![text("q")]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
}

#[test]
fn a_big_transaction() {
    let dir = TempDir::new("wal-write-big");
    let db = setup(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('kept');",
    );
    let padding = "x".repeat(300);
    let mut database = Database::open(&db).unwrap();
    database.query("BEGIN").unwrap();
    for i in 0..3000 {
        let sql = format!("INSERT INTO t(a) VALUES ('{i:05} {padding}')");
        database.query(&sql).unwrap();
    }
    database.query("COMMIT").unwrap();

    let copy = copy_pair(&dir);
    assert_eq!(
        reference::query(&copy, "SELECT count(*) FROM t;").unwrap(),
        vec![vec![Val::Int(3001)]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );
}

#[test]
fn rsqlite_reads_its_own_wal_after_a_reopen() {
    let dir = TempDir::new("wal-write-reopen");
    let db = setup(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('kept');",
    );
    let mut database = Database::open(&db).unwrap();
    database.query("INSERT INTO t(a) VALUES ('mine')").unwrap();
    let sql = "SELECT a FROM t ORDER BY id";
    // The copy has the WAL of a program that stopped with no close.
    let stopped = copy_pair(&dir);
    assert!(std::fs::metadata(wal_of(&stopped)).unwrap().len() > 0);
    assert_eq!(
        rsqlite_rows(&stopped, sql),
        vec![vec![text("kept")], vec![text("mine")]]
    );
    let copy = copy_pair(&dir);
    drop(database);
    assert!(!wal_of(&db).exists());
    assert_eq!(
        rsqlite_rows(&db, sql),
        vec![vec![text("kept")], vec![text("mine")]]
    );
    assert_eq!(
        reference::query(&copy, "PRAGMA integrity_check;").unwrap(),
        vec![vec![text("ok")]]
    );

    // The reference program writes after rsqlite, on the real files.
    reference::exec(&db, "INSERT INTO t(a) VALUES ('theirs');").unwrap();
    assert_eq!(
        rsqlite_rows(&db, sql),
        vec![vec![text("kept")], vec![text("mine")], vec![text("theirs")]]
    );
}
