//! The file locks between connections and between programs: the errors of
//! a busy database, and files that stay correct.

use crate::reference::{self, Sqlite3, TempDir, Val};
use rsqlite::Database;

#[test]
fn a_commit_waits_for_the_readers() {
    let dir = TempDir::new("lock-commit-busy");
    let path = dir.file("a.db");
    let mut reader = Database::open(&path).unwrap();
    reader.query("CREATE TABLE t(a)").unwrap();
    let mut writer = Database::open(&path).unwrap();

    // The reader keeps SHARED until the end of its transaction.
    reader.query("BEGIN").unwrap();
    reader.query("SELECT * FROM t").unwrap();

    // A statement without BEGIN: the change goes away.
    let err = writer.query("INSERT INTO t VALUES (1)").unwrap_err();
    assert_eq!(err.to_string(), "database is locked");

    // A transaction of BEGIN stays, and COMMIT can run again.
    writer.query("BEGIN").unwrap();
    writer.query("INSERT INTO t VALUES (2)").unwrap();
    let err = writer.query("COMMIT").unwrap_err();
    assert_eq!(err.to_string(), "database is locked");
    reader.query("COMMIT").unwrap();
    writer.query("COMMIT").unwrap();

    let rows = reader.query("SELECT a FROM t").unwrap();
    assert_eq!(format!("{:?}", rows.rows), "[[Integer(2)]]");
}

#[cfg(unix)]
#[test]
fn a_wal_database_that_sqlite3_has_open_is_read_and_written() {
    let dir = TempDir::new("lock-wal-shm");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA journal_mode = wal; CREATE TABLE t(a); INSERT INTO t VALUES (1);",
    )
    .unwrap();

    // sqlite3 reads: it has the WAL open until it closes.
    let mut other = Sqlite3::open(&db);
    assert_eq!(other.run("SELECT count(*) FROM t;"), "1\n");
    let mut mine = Database::open(&db).unwrap();
    let rows = mine.query("SELECT count(*) FROM t").unwrap().rows;
    assert_eq!(format!("{rows:?}"), "[[Integer(1)]]");
    mine.query("INSERT INTO t VALUES (2)").unwrap();
    assert_eq!(other.run("SELECT count(*) FROM t;"), "2\n");
    drop(other);

    // rsqlite has a transaction: sqlite3 opens the WAL and reads the state
    // before it, and it cannot write.
    mine.query("BEGIN").unwrap();
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    let mut other = Sqlite3::open(&db);
    assert_eq!(other.run("SELECT count(*) FROM t;"), "2\n");
    let out = other.run("INSERT INTO t VALUES (4);");
    assert!(out.contains("database is locked"), "{out}");
    mine.query("COMMIT").unwrap();
    assert_eq!(other.run("SELECT count(*) FROM t;"), "3\n");
    assert_eq!(other.run("PRAGMA integrity_check;"), "ok\n");
    drop((other, mine));

    let rows = reference::query(&db, "SELECT a FROM t ORDER BY a").unwrap();
    let want = [1, 2, 3].map(|a| vec![Val::Int(a)]);
    assert_eq!(rows, want);
}

#[cfg(unix)]
#[test]
fn a_close_in_another_thread_does_not_drop_a_lock() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = TempDir::new("lock-close");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE t(a); INSERT INTO t VALUES (1);").unwrap();
    let mut other = Sqlite3::open(&db);
    let stop = AtomicBool::new(false);
    let free = std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    drop(Database::open(&db).unwrap());
                }
            });
        }
        let mut free = 0;
        for _ in 0..1500 {
            let mut mine = Database::open(&db).unwrap();
            mine.query("BEGIN; SELECT a FROM t").unwrap();
            // The SHARED lock of the transaction stops this.
            let out = other.run("BEGIN EXCLUSIVE; ROLLBACK;");
            free += u32::from(!out.contains("database is locked"));
        }
        stop.store(true, Ordering::Relaxed);
        free
    });
    assert_eq!(free, 0, "the lock was gone");
}
