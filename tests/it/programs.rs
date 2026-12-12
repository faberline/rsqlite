//! `rsqlite` and the reference `sqlite3` on one database file at the same
//! time. The two programs share the file locks of SQLite: a busy lock gives
//! an error, never wrong data. After each case, `PRAGMA integrity_check` of
//! `sqlite3` gives `ok`. No test waits for a fixed time: a test that waits
//! for a state tries again until a time limit.

use crate::reference::{self, Sqlite3, TempDir, Val};
use rsqlite::{Database, Error};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The longest time that a writer tries again on a busy lock.
const LIMIT: Duration = Duration::from_secs(60);

/// A database with a table `t` of `rows` rows, made by `sqlite3`.
fn database(dir: &TempDir, rows: usize) -> std::path::PathBuf {
    let db = dir.file("a.db");
    reference::exec(
        &db,
        &format!(
            "CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows})
             INSERT INTO t(a, b) SELECT i, printf('%0500d', i) FROM n WHERE i <= {rows};"
        ),
    )
    .unwrap();
    db
}

fn count(db: &mut Database) -> rsqlite::Result<i64> {
    let rows = db.query("SELECT count(*) FROM t")?;
    match rows.rows[0][0] {
        rsqlite::Value::Integer(n) => Ok(n),
        ref other => panic!("count: {other:?}"),
    }
}

fn is_busy<T: std::fmt::Debug>(result: rsqlite::Result<T>) -> bool {
    match result {
        Err(Error::Busy(message)) => message == "database is locked",
        other => panic!("not busy: {other:?}"),
    }
}

fn integrity_ok(db: &Path) {
    let rows = reference::query(db, "PRAGMA integrity_check").unwrap();
    assert_eq!(rows, vec![vec![Val::Text("ok".into())]]);
}

#[test]
fn readers_of_both_programs_read_at_the_same_time() {
    let dir = TempDir::new("programs-readers");
    let db = database(&dir, 100);

    // sqlite3 holds a read transaction: rsqlite reads.
    let mut other = Sqlite3::open(&db);
    assert_eq!(other.run("BEGIN; SELECT count(*) FROM t;"), "100\n");
    let mut mine = Database::open(&db).unwrap();
    assert_eq!(count(&mut mine).unwrap(), 100);

    // rsqlite holds a read transaction too: sqlite3 still reads.
    mine.query("BEGIN").unwrap();
    assert_eq!(count(&mut mine).unwrap(), 100);
    assert_eq!(other.run("SELECT sum(a) FROM t;"), "5050\n");
    assert_eq!(other.run("COMMIT;"), "");
    assert_eq!(count(&mut mine).unwrap(), 100);
    mine.query("COMMIT").unwrap();
    drop(other);
    integrity_ok(&db);
}

#[test]
fn a_writer_waits_for_the_readers_of_the_other_program() {
    let dir = TempDir::new("programs-writer");
    let db = database(&dir, 10);
    let mut mine = Database::open(&db).unwrap();
    let mut other = Sqlite3::open(&db);

    // sqlite3 reads: an rsqlite write is busy and changes nothing.
    assert_eq!(other.run("BEGIN; SELECT count(*) FROM t;"), "10\n");
    assert!(is_busy(mine.query("INSERT INTO t(b) VALUES ('x')")));
    assert_eq!(other.run("SELECT count(*) FROM t;"), "10\n");
    assert_eq!(other.run("COMMIT;"), "");
    mine.query("INSERT INTO t(b) VALUES ('x')").unwrap();
    assert_eq!(other.run("SELECT count(*) FROM t;"), "11\n");

    // rsqlite reads: a sqlite3 write is busy and changes nothing.
    mine.query("BEGIN").unwrap();
    assert_eq!(count(&mut mine).unwrap(), 11);
    let out = other.run("INSERT INTO t(b) VALUES ('y');");
    assert!(out.contains("database is locked"), "{out}");
    assert_eq!(count(&mut mine).unwrap(), 11);
    mine.query("COMMIT").unwrap();
    assert_eq!(other.run("INSERT INTO t(b) VALUES ('y');"), "");
    assert_eq!(count(&mut mine).unwrap(), 12);

    // rsqlite has a write transaction: sqlite3 reads the old rows, and it
    // cannot write.
    mine.query("BEGIN").unwrap();
    mine.query("DELETE FROM t WHERE a > 5").unwrap();
    assert_eq!(other.run("SELECT count(*) FROM t;"), "12\n");
    let out = other.run("INSERT INTO t(b) VALUES ('z');");
    assert!(out.contains("database is locked"), "{out}");
    mine.query("COMMIT").unwrap();
    assert_eq!(other.run("SELECT count(*) FROM t;"), "5\n");

    // sqlite3 has a write transaction: rsqlite reads the old rows, and it
    // cannot write.
    assert_eq!(other.run("BEGIN; DELETE FROM t WHERE a > 2;"), "");
    assert_eq!(count(&mut mine).unwrap(), 5);
    assert!(is_busy(mine.query("INSERT INTO t(b) VALUES ('w')")));
    assert_eq!(other.run("COMMIT;"), "");
    assert_eq!(count(&mut mine).unwrap(), 2);
    drop(other);
    integrity_ok(&db);
}

/// Run `sql` in rsqlite. Try again while the database is busy, until
/// [`LIMIT`].
fn retry(db: &mut Database, sql: &str) {
    let start = Instant::now();
    loop {
        match db.query(sql) {
            Ok(_) => return,
            Err(Error::Busy(_)) if start.elapsed() < LIMIT => std::thread::yield_now(),
            Err(e) => panic!("{sql}: {e}"),
        }
    }
}

#[test]
fn two_writers_of_two_programs_take_turns() {
    const ROWS: usize = 300;
    let dir = TempDir::new("programs-writers");
    let db = database(&dir, 0);

    // sqlite3 inserts its rows; it tries again on a busy lock until the
    // limit (`.timeout`).
    let mut script = format!(".timeout {}\n", LIMIT.as_millis());
    for i in 0..ROWS {
        script.push_str(&format!("INSERT INTO t(b) VALUES ('sqlite3 {i}');\n"));
    }
    let mut child = Command::new(reference::program())
        .arg("-bail")
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || input.write_all(script.as_bytes()));

    // rsqlite inserts its rows at the same time.
    let mut mine = Database::open(&db).unwrap();
    for i in 0..ROWS {
        retry(
            &mut mine,
            &format!("INSERT INTO t(b) VALUES ('rsqlite {i}')"),
        );
    }
    writer.join().unwrap().unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let rows = reference::query(
        &db,
        "SELECT substr(b, 1, instr(b, ' ') - 1), count(*) FROM t GROUP BY 1 ORDER BY 1",
    )
    .unwrap();
    let want = |name: &str| vec![Val::Text(name.into()), Val::Int(ROWS as i64)];
    assert_eq!(rows, vec![want("rsqlite"), want("sqlite3")]);
    integrity_ok(&db);
}

#[test]
fn rsqlite_puts_back_the_hot_journal_of_a_killed_sqlite3() {
    let dir = TempDir::new("programs-crash-sqlite3");
    let db = database(&dir, 400);
    let before = std::fs::read(&db).unwrap();

    // A small page cache makes sqlite3 write changed pages to the database
    // file before the commit. Then it is killed.
    let mut other = Sqlite3::open(&db);
    let out = other.run("PRAGMA cache_size = 10; BEGIN; UPDATE t SET b = upper(b) || 'x';");
    assert_eq!(out, "");
    assert!(dir.file("a.db-journal").exists());
    assert_ne!(std::fs::read(&db).unwrap(), before, "no page was written");
    other.kill();

    // The journal is hot: rsqlite puts it back before its first read.
    let mut mine = Database::open(&db).unwrap();
    assert_eq!(count(&mut mine).unwrap(), 400);
    let rows = mine
        .query("SELECT count(*) FROM t WHERE b LIKE '%x'")
        .unwrap();
    assert_eq!(format!("{:?}", rows.rows), "[[Integer(0)]]");
    drop(mine);
    assert!(!dir.file("a.db-journal").exists());
    assert_eq!(std::fs::read(&db).unwrap(), before);
    integrity_ok(&db);
}

/// The environment variable that makes [`rsqlite_writer`] run: the path of
/// the database.
const WRITER: &str = "RSQLITE_TEST_PROGRAMS_WRITER";

/// In a child process: change the database of [`WRITER`] until the process
/// is killed (at most a million times). Transaction `i` inserts one row and
/// puts `i` (6 digits) at the start of the first 50 rows. It prints the
/// number of each committed transaction. In a normal test run it does
/// nothing.
#[test]
fn rsqlite_writer() {
    let Ok(path) = std::env::var(WRITER) else {
        return;
    };
    let mut db = Database::open(Path::new(&path)).unwrap();
    for i in 1..1_000_000 {
        db.query("BEGIN").unwrap();
        let row = format!("{i:06}{}", "0".repeat(1000));
        db.query(&format!("INSERT INTO t(b) VALUES ('{row}')"))
            .unwrap();
        db.query(&format!(
            "UPDATE t SET b = '{i:06}' || substr(b, 7) WHERE a <= 50"
        ))
        .unwrap();
        db.query("COMMIT").unwrap();
        println!("committed {i}");
    }
}

#[test]
fn sqlite3_opens_the_file_of_a_killed_rsqlite() {
    let dir = TempDir::new("programs-crash-rsqlite");
    let db = database(&dir, 100);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "programs::rsqlite_writer",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(WRITER, &db)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    // Kill the writer after some commits, at a time that the test does not
    // choose: in a commit or between two commits.
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut committed = 0;
    let mut line = String::new();
    while committed < 20 {
        line.clear();
        assert!(out.read_line(&mut line).unwrap() > 0, "the writer stopped");
        if let Some(n) = line.trim().strip_prefix("committed ") {
            committed = n.parse().unwrap();
        }
    }
    child.kill().unwrap();
    child.wait().unwrap();

    // sqlite3 puts back a hot journal if there is one. Each transaction is
    // there whole or not at all: the number of new rows is the number of
    // the last transaction in the first 50 rows.
    let rows = reference::query(
        &db,
        "SELECT count(DISTINCT substr(b, 1, 6)), max(CAST(substr(b, 1, 6) AS INTEGER)),
                (SELECT count(*) FROM t) - 100
         FROM t WHERE a <= 50",
    )
    .unwrap();
    let [Val::Int(1), Val::Int(last), Val::Int(new)] = rows[0][..] else {
        panic!("{rows:?}")
    };
    assert_eq!(last, new);
    assert!(last >= committed, "{last} after {committed} commits");
    // The kill can leave a journal with no bytes: rsqlite made the file and
    // wrote nothing, or the commit was complete. sqlite3 does not remove such
    // a file when it reads. A journal with content must be gone.
    let left = std::fs::metadata(dir.file("a.db-journal")).map_or(0, |m| m.len());
    assert_eq!(left, 0, "the journal was not put back");
    integrity_ok(&db);
}
