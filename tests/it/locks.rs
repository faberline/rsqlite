//! The file locks between connections and between programs: the errors of
//! a busy database, and files that stay correct.

use crate::reference::{self, TempDir, Val};
use rsqlite::Database;
use std::io::{BufRead, BufReader, PipeReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};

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

/// The reference program as a second connection that stays open. It reads
/// its commands from a pipe, so a test can run SQL in it between the steps
/// of `rsqlite`. Its errors come on the same pipe as its output.
pub struct Sqlite3 {
    child: Child,
    input: ChildStdin,
    output: BufReader<PipeReader>,
}

/// The line that ends the output of each [`Sqlite3::run`].
const DONE: &str = "-- sqlite3 done --";

impl Sqlite3 {
    pub fn open(db: &Path) -> Sqlite3 {
        let (reader, writer) = std::io::pipe().unwrap();
        let mut child = Command::new(reference::program())
            .arg(db)
            .stdin(Stdio::piped())
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        Sqlite3 {
            child,
            input,
            output: BufReader::new(reader),
        }
    }

    /// Run `sql` and return its output and its error lines.
    pub fn run(&mut self, sql: &str) -> String {
        writeln!(self.input, "{sql}\n.print '{DONE}'").unwrap();
        self.input.flush().unwrap();
        let mut out = String::new();
        loop {
            let mut line = String::new();
            let read = self.output.read_line(&mut line).unwrap();
            assert!(read > 0, "sqlite3 stopped; output: {out}");
            if line.trim_end() == DONE {
                return out;
            }
            out.push_str(&line);
        }
    }
}

impl Drop for Sqlite3 {
    fn drop(&mut self) {
        let _ = writeln!(self.input, ".quit");
        let _ = self.input.flush();
        let _ = self.child.wait();
    }
}

#[test]
fn a_wal_database_that_sqlite3_has_open_is_busy() {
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
    for sql in ["SELECT count(*) FROM t", "INSERT INTO t VALUES (2)"] {
        let err = mine.query(sql).unwrap_err();
        assert!(matches!(err, rsqlite::Error::Busy(_)), "{sql}: {err}");
    }
    drop(other);

    // rsqlite has a transaction: sqlite3 cannot open the WAL. sqlite3 tries
    // again by itself for some seconds, then it gives the error.
    mine.query("BEGIN").unwrap();
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    let mut other = Sqlite3::open(&db);
    let out = other.run("SELECT count(*) FROM t;");
    assert!(out.contains("locking protocol"), "{out}");
    // sqlite3 keeps its lock on the database file while it is open.
    let err = mine.query("COMMIT").unwrap_err();
    assert!(matches!(err, rsqlite::Error::Busy(_)), "{err}");
    drop(other);
    mine.query("COMMIT").unwrap();
    let mut other = Sqlite3::open(&db);
    assert_eq!(other.run("SELECT count(*) FROM t;"), "2\n");
    assert_eq!(other.run("PRAGMA integrity_check;"), "ok\n");
    drop(other);

    let rows = reference::query(&db, "SELECT a FROM t ORDER BY a").unwrap();
    assert_eq!(rows, vec![vec![Val::Int(1)], vec![Val::Int(3)]]);
}
