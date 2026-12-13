//! A database in WAL mode that rsqlite and the reference `sqlite3` program
//! have open at the same time, or two connections of rsqlite in one process.
//! The tests run the two programs step by step. Only the last test runs them
//! at the same moment, and no test waits for a time as a proof.

use crate::reference::{self, Sqlite3, TempDir, Val};
use rsqlite::{Database, Error, Value};
use std::path::{Path, PathBuf};

/// A database in WAL mode with the table `t(a)` and the row 1.
fn make(name: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(name);
    let path = dir.file("a.db");
    reference::exec(
        &path,
        "PRAGMA journal_mode = wal; CREATE TABLE t(a); INSERT INTO t VALUES (1);",
    )
    .unwrap();
    (dir, path)
}

const LIST: &str = "SELECT group_concat(a) FROM t";

/// The rows of `t` that rsqlite sees, with a comma between them.
fn list(db: &mut Database) -> String {
    match &db.query(LIST).unwrap().rows[0][0] {
        Value::Text(text) => text.clone(),
        other => panic!("{other:?}"),
    }
}

/// The rows of `t` that sqlite3 sees.
fn list_of(other: &mut Sqlite3) -> String {
    other.run(&format!("{LIST};")).trim_end().to_string()
}

/// Run a statement in sqlite3 that gives no output and no error.
fn quiet(other: &mut Sqlite3, sql: &str) {
    assert_eq!(other.run(sql), "", "{sql}");
}

fn assert_busy(db: &mut Database, sql: &str) {
    let error = db.query(sql).unwrap_err();
    assert!(matches!(error, Error::Busy(_)), "{sql}: {error}");
}

/// `sql` in sqlite3 gives the error of a busy database.
fn assert_locked(other: &mut Sqlite3, sql: &str) {
    let out = other.run(sql);
    assert!(out.contains("database is locked"), "{sql}: {out}");
}

/// All programs are closed: a new sqlite3 reads the rows `want` and finds no
/// fault.
fn assert_end(path: &Path, want: &str) {
    let rows = reference::query(path, &format!("{LIST}; PRAGMA integrity_check;")).unwrap();
    let text = |text: &str| vec![Val::Text(text.to_string())];
    assert_eq!(rows, [text(want), text("ok")]);
}

/// `PRAGMA wal_checkpoint` with `mode`: the value `busy`.
fn checkpoint(db: &mut Database, mode: &str) -> i64 {
    let sql = format!("PRAGMA wal_checkpoint = {mode}");
    match db.query(&sql).unwrap().rows[0][0] {
        Value::Integer(busy) => busy,
        ref other => panic!("{other:?}"),
    }
}

fn wal_len(path: &Path) -> u64 {
    let wal = format!("{}-wal", path.display());
    std::fs::metadata(wal).map_or(0, |meta| meta.len())
}

#[test]
fn both_programs_read_the_commits_of_the_other() {
    let (_dir, path) = make("shared-both");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    let mut want = "1".to_string();
    for k in 2..40 {
        if k % 2 == 0 {
            mine.query(&format!("INSERT INTO t VALUES ({k})")).unwrap();
        } else {
            quiet(&mut other, &format!("INSERT INTO t VALUES ({k});"));
        }
        want.push_str(&format!(",{k}"));
        assert_eq!(list(&mut mine), want);
        assert_eq!(list_of(&mut other), want);
    }
    // A change of the schema too.
    mine.query("CREATE TABLE u(b)").unwrap();
    quiet(&mut other, "INSERT INTO u VALUES (5); ALTER TABLE u ADD c;");
    let rows = mine.query("SELECT b, c FROM u").unwrap().rows;
    assert_eq!(rows, [[Value::Integer(5), Value::Null]]);
    drop((mine, other));
    assert_end(&path, &want);
}

#[test]
fn a_transaction_of_rsqlite_sees_one_state() {
    let (_dir, path) = make("shared-snapshot");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    mine.query("BEGIN").unwrap();
    assert_eq!(list(&mut mine), "1");
    // The reader does not stop the writer.
    quiet(&mut other, "INSERT INTO t VALUES (2);");
    quiet(&mut other, "DELETE FROM t WHERE a = 1;");
    assert_eq!(list(&mut mine), "1");
    // A checkpoint that waits for nobody copies what it can: nothing that
    // the reader sees changes.
    other.run("PRAGMA wal_checkpoint;");
    assert_eq!(list(&mut mine), "1");
    // A change that comes from the old state would undo the commits. The
    // transaction stays.
    assert_busy(&mut mine, "INSERT INTO t VALUES (9)");
    assert_eq!(list(&mut mine), "1");
    quiet(&mut other, "INSERT INTO t VALUES (3);");
    mine.query("COMMIT").unwrap();
    assert_eq!(list(&mut mine), "2,3");
    drop((mine, other));
    assert_end(&path, "2,3");
}

#[test]
fn a_transaction_of_sqlite3_sees_one_state() {
    let (_dir, path) = make("shared-snapshot-other");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    quiet(&mut other, "BEGIN;");
    assert_eq!(list_of(&mut other), "1");
    mine.query("INSERT INTO t VALUES (2)").unwrap();
    mine.query("DELETE FROM t WHERE a = 1").unwrap();
    assert_eq!(list_of(&mut other), "1");
    assert_eq!(checkpoint(&mut mine, "full"), 1);
    assert_eq!(checkpoint(&mut mine, "truncate"), 1);
    assert_eq!(list_of(&mut other), "1");
    assert_locked(&mut other, "INSERT INTO t VALUES (9);");
    quiet(&mut other, "COMMIT;");
    assert_eq!(list_of(&mut other), "2");
    // Now the checkpoint works, with sqlite3 open.
    assert_eq!(checkpoint(&mut mine, "truncate"), 0);
    assert_eq!(wal_len(&path), 0);
    assert_eq!(list_of(&mut other), "2");
    drop((mine, other));
    assert_end(&path, "2");
}

#[test]
fn a_transaction_that_has_read_nothing_gets_the_newest_state() {
    let (_dir, path) = make("shared-begin");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    mine.query("BEGIN").unwrap();
    quiet(&mut other, "INSERT INTO t VALUES (2);");
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    assert_eq!(list(&mut mine), "1,2,3");
    assert_eq!(list_of(&mut other), "1,2");
    mine.query("COMMIT").unwrap();
    assert_eq!(list_of(&mut other), "1,2,3");
    // The state is the one of the first read, not the one of `BEGIN`.
    mine.query("BEGIN").unwrap();
    quiet(&mut other, "UPDATE t SET a = 7 WHERE a = 3;");
    assert_eq!(other.run("PRAGMA wal_checkpoint = truncate;"), "0|0|0\n");
    assert_eq!(list(&mut mine), "1,2,7");
    quiet(&mut other, "UPDATE t SET a = 3 WHERE a = 7;");
    assert_eq!(list(&mut mine), "1,2,7");
    mine.query("COMMIT").unwrap();
    // Each statement of one call sees the newest state.
    let sql = "SELECT a FROM t; INSERT INTO t VALUES (4); SELECT count(*) FROM t";
    assert_eq!(mine.query(sql).unwrap().rows, [[Value::Integer(4)]]);
    drop((mine, other));
    assert_end(&path, "1,2,3,4");
}

#[test]
fn the_second_writer_is_busy() {
    let (_dir, path) = make("shared-writers");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    mine.query("BEGIN").unwrap();
    mine.query("INSERT INTO t VALUES (2)").unwrap();
    assert_locked(&mut other, "INSERT INTO t VALUES (9);");
    // The writer does not stop a reader.
    assert_eq!(list_of(&mut other), "1");
    mine.query("COMMIT").unwrap();
    quiet(&mut other, "INSERT INTO t VALUES (3);");

    quiet(&mut other, "BEGIN; INSERT INTO t VALUES (4);");
    assert_busy(&mut mine, "INSERT INTO t VALUES (9)");
    assert_eq!(checkpoint(&mut mine, "full"), 1);
    assert_eq!(list(&mut mine), "1,2,3");
    // In a transaction, the error of one statement does not end it.
    mine.query("BEGIN").unwrap();
    assert_busy(&mut mine, "INSERT INTO t VALUES (9)");
    quiet(&mut other, "COMMIT;");
    mine.query("INSERT INTO t VALUES (5)").unwrap();
    mine.query("COMMIT").unwrap();
    assert_eq!(list_of(&mut other), "1,2,3,4,5");
    drop((mine, other));
    assert_end(&path, "1,2,3,4,5");
}

#[test]
fn an_idle_connection_stays_connected_after_sqlite3_closes() {
    let (_dir, path) = make("shared-idle");
    let mut mine = Database::open(&path).unwrap();
    assert_eq!(list(&mut mine), "1");
    // sqlite3 closes. As the last one it would remove the WAL, and the next
    // commit of rsqlite would go to a file with no name.
    reference::exec(&path, "INSERT INTO t VALUES (2);").unwrap();
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    let rows = reference::query(&path, &format!("{LIST};")).unwrap();
    assert_eq!(rows, [[Val::Text("1,2,3".into())]]);
    // Also when the connection did no read since its open.
    let mut idle = Database::open(&path).unwrap();
    drop(mine);
    reference::exec(&path, "INSERT INTO t VALUES (4);").unwrap();
    idle.query("INSERT INTO t VALUES (5)").unwrap();
    assert_end(&path, "1,2,3,4,5");
    drop(idle);
    assert_end(&path, "1,2,3,4,5");
}

#[test]
fn a_truncate_checkpoint_of_sqlite3_is_busy_with_a_reader_of_rsqlite() {
    let (_dir, path) = make("shared-truncate");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    mine.query("BEGIN").unwrap();
    assert_eq!(list(&mut mine), "1");
    quiet(&mut other, "INSERT INTO t VALUES (2);");
    let out = other.run("PRAGMA wal_checkpoint = truncate;");
    assert!(out.starts_with("1|"), "{out}");
    assert!(wal_len(&path) > 0);
    assert_eq!(list(&mut mine), "1");
    mine.query("COMMIT").unwrap();
    assert_eq!(other.run("PRAGMA wal_checkpoint = truncate;"), "0|0|0\n");
    assert_eq!(wal_len(&path), 0);
    assert_eq!(list(&mut mine), "1,2");
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    assert_eq!(list_of(&mut other), "1,2,3");
    drop((mine, other));
    assert_end(&path, "1,2,3");
}

#[test]
fn a_wal_that_starts_again_is_not_read_with_the_old_map() {
    let (_dir, path) = make("shared-restart");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    let mut want = "1".to_string();
    let mut add = |k: u32| {
        want.push_str(&format!(",{k}"));
        want.clone()
    };
    // rsqlite has a map of the old frames, and sqlite3 starts the WAL again.
    mine.query("INSERT INTO t VALUES (2)").unwrap();
    assert_eq!(list(&mut mine), add(2));
    for (k, mode) in (3..).zip(["passive", "full", "restart", "truncate"]) {
        let out = other.run(&format!("PRAGMA wal_checkpoint = {mode};"));
        assert!(out.starts_with("0|"), "{out}");
        quiet(&mut other, &format!("INSERT INTO t VALUES ({k});"));
        assert_eq!(list(&mut mine), add(k), "{mode}");
    }
    // And the other way: sqlite3 has the old map.
    for k in 10..13 {
        mine.query("PRAGMA wal_checkpoint").unwrap();
        mine.query(&format!("INSERT INTO t VALUES ({k})")).unwrap();
        assert_eq!(list_of(&mut other), add(k));
    }
    // The checkpoint of sqlite3, and rsqlite starts the WAL again.
    for k in 20..23 {
        let out = other.run("PRAGMA wal_checkpoint;");
        assert!(out.starts_with("0|"), "{out}");
        let before = wal_len(&path);
        mine.query(&format!("INSERT INTO t VALUES ({k})")).unwrap();
        // The file is not cut, and its first frames are used again.
        assert_eq!(wal_len(&path), before);
        assert_eq!(list_of(&mut other), add(k));
        assert_eq!(list(&mut mine), list_of(&mut other));
    }
    drop((mine, other));
    let end = add(99).trim_end_matches(",99").to_string();
    assert_end(&path, &end);
}

/// SQL that adds the rows `from..to` to `big(id, b)`, one row on each page.
fn big_rows(from: u32, to: u32) -> String {
    let text = "x".repeat(380);
    let rows: Vec<String> = (from..to).map(|id| format!("({id}, '{text}')")).collect();
    format!("INSERT INTO big VALUES {};", rows.join(", "))
}

/// A database with pages of 512 bytes, the table `t` and the empty table `big`.
fn make_big(name: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(name);
    let path = dir.file("a.db");
    reference::exec(
        &path,
        "PRAGMA page_size = 512; PRAGMA journal_mode = wal; CREATE TABLE t(a);
         INSERT INTO t VALUES (1); CREATE TABLE big(id INTEGER PRIMARY KEY, b TEXT);",
    )
    .unwrap();
    (dir, path)
}

/// The sum of the rows 1 to `rows` and their number.
fn sum_of(rows: u32) -> String {
    format!("{rows}|{}\n", u64::from(rows) * u64::from(rows + 1) / 2)
}

const BIG: &str = "SELECT count(*), coalesce(sum(id), 0) FROM big";

fn big_of(db: &mut Database) -> String {
    let row = db.query(BIG).unwrap().rows.remove(0);
    match (&row[0], &row[1]) {
        (Value::Integer(count), Value::Integer(sum)) => format!("{count}|{sum}\n"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_wal_of_sqlite3_that_needs_more_blocks_of_the_index() {
    let (_dir, path) = make_big("shared-long-other");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    other.run("PRAGMA wal_autocheckpoint = 0;");
    // Reads of rsqlite with the states of 1, 2 and 3 blocks. An old read
    // stays while the WAL gets longer.
    let mut old = Database::open(&path).unwrap();
    old.query("BEGIN").unwrap();
    assert_eq!(big_of(&mut old), "0|0\n");
    for (from, to) in [(1, 3000), (3000, 4500), (4500, 9000)] {
        quiet(&mut other, &big_rows(from, to));
        assert_eq!(big_of(&mut mine), sum_of(to - 1));
        assert_eq!(big_of(&mut old), "0|0\n");
        mine.query("DELETE FROM big WHERE id = 7").unwrap();
        quiet(
            &mut other,
            "INSERT INTO big SELECT 7, b FROM big WHERE id = 8;",
        );
        assert_eq!(big_of(&mut mine), sum_of(to - 1));
    }
    assert!(wal_len(&path) > 8158 * (512 + 24));
    old.query("COMMIT").unwrap();
    assert_eq!(big_of(&mut old), sum_of(8999));
    mine.query("PRAGMA wal_checkpoint").unwrap();
    assert_eq!(other.run(&format!("{BIG};")), sum_of(8999));
    drop((mine, old, other));
    assert_end(&path, "1");
}

#[test]
fn a_wal_of_rsqlite_that_needs_more_blocks_of_the_index() {
    let (_dir, path) = make_big("shared-long");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    other.run("PRAGMA wal_autocheckpoint = 0;");
    let mut old = Sqlite3::open(&path);
    quiet(&mut old, "BEGIN;");
    assert_eq!(old.run(&format!("{BIG};")), "0|0\n");
    for (from, to) in [(1, 3000), (3000, 4500), (4500, 9000)] {
        mine.query(&big_rows(from, to)).unwrap();
        assert_eq!(other.run(&format!("{BIG};")), sum_of(to - 1));
        assert_eq!(old.run(&format!("{BIG};")), "0|0\n");
        quiet(&mut other, "DELETE FROM big WHERE id = 7;");
        mine.query("INSERT INTO big SELECT 7, b FROM big WHERE id = 8")
            .unwrap();
        assert_eq!(other.run(&format!("{BIG};")), sum_of(to - 1));
    }
    assert!(wal_len(&path) > 8158 * (512 + 24));
    quiet(&mut old, "COMMIT;");
    assert_eq!(old.run(&format!("{BIG};")), sum_of(8999));
    assert_eq!(big_of(&mut mine), sum_of(8999));
    drop((mine, old, other));
    assert_end(&path, "1");
}

#[test]
fn a_commit_after_a_large_transaction_that_sqlite3_rolled_back() {
    let (_dir, path) = make_big("shared-rolled-back");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    other.run("PRAGMA cache_size = 5; PRAGMA wal_autocheckpoint = 0;");
    let start = wal_len(&path);
    quiet(&mut other, "BEGIN;");
    quiet(&mut other, &big_rows(1, 5000));
    // The cache of sqlite3 is small: the frames are in the WAL already.
    let long = wal_len(&path);
    assert!(long > start + 4000 * (512 + 24), "{long}");
    assert_eq!(big_of(&mut mine), "0|0\n");
    quiet(&mut other, "ROLLBACK;");
    assert_eq!(big_of(&mut mine), "0|0\n");
    for k in 2..9 {
        mine.query(&format!("INSERT INTO t VALUES ({k})")).unwrap();
        mine.query(&big_rows(k - 1, k)).unwrap();
        assert_eq!(other.run(&format!("{BIG};")), sum_of(k - 1));
    }
    assert_eq!(wal_len(&path), long, "the file is not cut");
    assert_eq!(list_of(&mut other), "1,2,3,4,5,6,7,8");
    // A stop of both programs: the next one builds the index from the file.
    other.kill();
    drop(mine);
    let mut mine = Database::open(&path).unwrap();
    assert_eq!(list(&mut mine), "1,2,3,4,5,6,7,8");
    drop(mine);
    assert_end(&path, "1,2,3,4,5,6,7,8");
}

#[test]
fn two_connections_of_one_process_work_like_two_programs() {
    let (_dir, path) = make("shared-process");
    let mut one = Database::open(&path).unwrap();
    let mut two = Database::open(&path).unwrap();
    // A reader and a writer.
    one.query("BEGIN").unwrap();
    assert_eq!(list(&mut one), "1");
    two.query("INSERT INTO t VALUES (2)").unwrap();
    assert_eq!((list(&mut one), list(&mut two)), ("1".into(), "1,2".into()));
    // A checkpoint with the reader.
    assert_eq!(checkpoint(&mut two, "full"), 1);
    assert_busy(&mut one, "INSERT INTO t VALUES (9)");
    one.query("COMMIT").unwrap();
    assert_eq!(checkpoint(&mut two, "full"), 0);
    assert_eq!(list(&mut one), "1,2");
    // Two writers.
    one.query("BEGIN").unwrap();
    one.query("INSERT INTO t VALUES (3)").unwrap();
    assert_busy(&mut two, "INSERT INTO t VALUES (9)");
    one.query("COMMIT").unwrap();
    two.query("INSERT INTO t VALUES (4)").unwrap();
    // The close of one connection does not drop the locks of the other: a
    // sqlite3 that closes does not remove the files.
    two.query("BEGIN").unwrap();
    assert_eq!(list(&mut two), "1,2,3,4");
    drop(one);
    reference::exec(&path, "INSERT INTO t VALUES (5);").unwrap();
    let mut other = Sqlite3::open(&path);
    let out = other.run("PRAGMA wal_checkpoint = truncate;");
    assert!(out.starts_with("1|"), "{out}");
    assert_eq!(list(&mut two), "1,2,3,4");
    two.query("COMMIT").unwrap();
    two.query("INSERT INTO t VALUES (6)").unwrap();
    drop((two, other));
    assert_end(&path, "1,2,3,4,5,6");
}

#[test]
fn a_switch_of_the_journal_mode_needs_the_only_connection() {
    let (_dir, path) = make("shared-mode");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    assert_eq!(list_of(&mut other), "1");
    mine.query("PRAGMA wal_checkpoint").unwrap();
    // sqlite3 is idle, and it has the WAL open.
    assert_busy(&mut mine, "PRAGMA journal_mode = delete");
    assert_eq!(list(&mut mine), "1");
    let out = other.run("PRAGMA journal_mode = delete;");
    assert!(out.contains("locked"), "{out}");
    drop(other);
    let rows = mine.query("PRAGMA journal_mode = delete").unwrap().rows;
    assert_eq!(rows, [[Value::Text("delete".into())]]);
    // Now no lock stays between two statements.
    let mut other = Sqlite3::open(&path);
    quiet(&mut other, "INSERT INTO t VALUES (2);");
    assert_eq!(list(&mut mine), "1,2");
    assert_eq!(other.run("PRAGMA journal_mode = wal;"), "wal\n");
    // rsqlite sees the new mode at its next read.
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    assert!(wal_len(&path) > 0);
    assert_eq!(list_of(&mut other), "1,2,3");
    drop(other);
    // The switch of rsqlite, with a statement after it in one call.
    let sql = "PRAGMA wal_checkpoint; PRAGMA journal_mode = delete; \
               PRAGMA journal_mode = wal; INSERT INTO t VALUES (4)";
    mine.query(sql).unwrap();
    assert!(wal_len(&path) > 0);
    reference::exec(&path, "INSERT INTO t VALUES (5);").unwrap();
    mine.query("INSERT INTO t VALUES (6)").unwrap();
    drop(mine);
    assert_end(&path, "1,2,3,4,5,6");
}

#[test]
fn a_read_only_database_file_is_read_and_not_written() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, path) = make("shared-read-only");
    // A program that stops leaves frames in the WAL.
    let mut stops = Sqlite3::open(&path);
    quiet(&mut stops, "INSERT INTO t VALUES (2);");
    stops.kill();
    assert!(wal_len(&path) > 0);
    let mode = |mode| std::fs::Permissions::from_mode(mode);
    std::fs::set_permissions(&path, mode(0o444)).unwrap();
    let len = wal_len(&path);
    let mut mine = Database::open(&path).unwrap();
    for sql in ["INSERT INTO t VALUES (9)", "PRAGMA wal_checkpoint"] {
        let error = mine.query(sql).unwrap_err();
        let text = error.to_string();
        assert!(
            matches!(error, Error::Io(_)) && text.contains("read-only"),
            "{sql}: {text}"
        );
        assert_eq!(list(&mut mine), "1,2");
    }
    assert_eq!(wal_len(&path), len);
    let mut other = Sqlite3::open(&path);
    let out = other.run("INSERT INTO t VALUES (9);");
    assert!(out.contains("readonly database"), "{out}");
    assert_eq!(list_of(&mut other), "1,2");
    drop((mine, other));
    std::fs::set_permissions(&path, mode(0o644)).unwrap();
    let mut mine = Database::open(&path).unwrap();
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    drop(mine);
    assert_end(&path, "1,2,3");
}

#[test]
fn a_vacuum_changes_no_row_of_a_reader() {
    let (_dir, path) = make_big("shared-vacuum");
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    mine.query(&big_rows(1, 400)).unwrap();
    mine.query("INSERT INTO t SELECT id FROM big; DELETE FROM t WHERE a > 3")
        .unwrap();
    let pages = |other: &mut Sqlite3| -> u32 {
        let out = other.run("PRAGMA page_count;");
        out.trim().parse().unwrap()
    };
    // The VACUUM of rsqlite with a reader in sqlite3.
    quiet(&mut other, "BEGIN;");
    assert_eq!(other.run(&format!("{BIG};")), sum_of(399));
    let before = pages(&mut other);
    mine.query("DELETE FROM big WHERE id > 100").unwrap();
    mine.query("VACUUM").unwrap();
    assert_eq!(other.run(&format!("{BIG};")), sum_of(399));
    assert_eq!(pages(&mut other), before);
    quiet(&mut other, "COMMIT;");
    assert_eq!(other.run(&format!("{BIG};")), sum_of(100));
    assert!(pages(&mut other) < before / 2);
    // And the other way.
    mine.query("BEGIN").unwrap();
    assert_eq!(big_of(&mut mine), sum_of(100));
    quiet(&mut other, "DELETE FROM big WHERE id > 10; VACUUM;");
    assert_eq!(big_of(&mut mine), sum_of(100));
    mine.query("COMMIT").unwrap();
    assert_eq!(big_of(&mut mine), sum_of(10));
    mine.query("PRAGMA wal_checkpoint").unwrap();
    let rows = list(&mut mine);
    drop((mine, other));
    assert_end(&path, &rows);
}

/// What rsqlite does in its transaction before sqlite3 makes the file.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Before {
    Nothing,
    Read,
    Change,
}

#[test]
fn a_database_that_appears_in_a_transaction_is_not_overwritten() {
    for mode in ["wal", "delete"] {
        // sqlite3 stays open, or it closes and can leave its WAL.
        for (stays, config) in [
            (true, ""),
            (false, ""),
            (false, ".dbconfig no_ckpt_on_close on\n"),
        ] {
            for before in [Before::Nothing, Before::Read, Before::Change] {
                let context = format!("{mode}, {stays}, {config}, {before:?}");
                let dir = TempDir::new("shared-appears");
                let path = dir.file("a.db");
                let mut mine = Database::open(&path).unwrap();
                mine.query("BEGIN").unwrap();
                match before {
                    Before::Nothing => {}
                    Before::Read => {
                        mine.query("SELECT count(*) FROM sqlite_schema").unwrap();
                    }
                    Before::Change => {
                        mine.query("CREATE TABLE u(x)").unwrap();
                    }
                }
                let mut other = Sqlite3::open(&path);
                other.run(&format!("{config}PRAGMA journal_mode = {mode};"));
                quiet(
                    &mut other,
                    "CREATE TABLE t(a); INSERT INTO t VALUES (1), (2);",
                );
                let mut other = stays.then_some(other);
                if before == Before::Nothing {
                    // The transaction sees the new database.
                    mine.query("CREATE TABLE u(x)").unwrap();
                } else {
                    // It has seen an empty database, and it does so still.
                    let seen = mine.query("SELECT count(*) FROM sqlite_schema");
                    let tables = i64::from(before == Before::Change);
                    assert_eq!(seen.unwrap().rows, [[Value::Integer(tables)]], "{context}");
                    for _ in 0..2 {
                        let sql = if before == Before::Read {
                            "CREATE TABLE u(x)"
                        } else {
                            "COMMIT"
                        };
                        assert_busy(&mut mine, sql);
                    }
                    // It stops no other program.
                    if let Some(other) = other.as_mut() {
                        quiet(
                            other,
                            "INSERT INTO t VALUES (3); DELETE FROM t WHERE a = 3;",
                        );
                    }
                    mine.query("ROLLBACK; BEGIN; CREATE TABLE u(x)").unwrap();
                }
                mine.query("INSERT INTO u VALUES (7)").unwrap();
                mine.query("COMMIT").unwrap();
                assert_eq!(list(&mut mine), "1,2", "{context}");
                if let Some(other) = other.as_mut() {
                    assert_eq!(other.run("SELECT x FROM u;"), "7\n", "{context}");
                }
                drop((mine, other));
                assert_end(&path, "1,2");
                let rows = reference::query(&path, "SELECT x FROM u").unwrap();
                assert_eq!(rows, [[Val::Int(7)]], "{context}");
            }
        }
    }
}

#[test]
fn a_new_wal_file_is_used_after_a_change_of_the_mode() {
    let (_dir, path) = make("shared-new-wal");
    let mut mine = Database::open(&path).unwrap();
    mine.query("INSERT INTO t VALUES (2)").unwrap();
    // rsqlite looked at the old WAL file, and it has the file open.
    mine.query("PRAGMA wal_checkpoint").unwrap();
    mine.query("PRAGMA journal_mode = delete").unwrap();
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    // sqlite3 removes that file and leaves a new one with frames.
    let mut other = Sqlite3::open(&path);
    other.run("PRAGMA journal_mode = wal;");
    quiet(&mut other, "INSERT INTO t VALUES (4);");
    drop(other);
    assert!(!PathBuf::from(format!("{}-wal", path.display())).exists());
    let mut other = Sqlite3::open(&path);
    other.run(".dbconfig no_ckpt_on_close on");
    quiet(&mut other, "INSERT INTO t VALUES (5);");
    assert!(wal_len(&path) > 0);
    // sqlite3 stays open, so the index is good, and rsqlite builds none: the
    // build would open the file again.
    assert_eq!(list(&mut mine), "1,2,3,4,5");
    mine.query("INSERT INTO t VALUES (6)").unwrap();
    drop((mine, other));
    assert_end(&path, "1,2,3,4,5,6");
}

#[test]
fn a_busy_switch_to_wal_mode_changes_nothing() {
    let dir = TempDir::new("shared-busy-switch");
    let path = dir.file("a.db");
    reference::exec(&path, "CREATE TABLE t(a); INSERT INTO t VALUES (1);").unwrap();
    let mut mine = Database::open(&path).unwrap();
    let mut other = Sqlite3::open(&path);
    quiet(&mut other, "BEGIN;");
    assert_eq!(list_of(&mut other), "1");
    assert_busy(&mut mine, "PRAGMA journal_mode = wal");
    // The switch is not a part of the next statement.
    let mode = mine.query("PRAGMA journal_mode").unwrap().rows;
    assert_eq!(mode, [[Value::Text("delete".into())]]);
    assert_busy(&mut mine, "INSERT INTO t VALUES (2)");
    quiet(&mut other, "COMMIT;");
    mine.query("INSERT INTO t VALUES (2)").unwrap();
    assert_eq!(other.run("PRAGMA journal_mode;"), "delete\n");
    assert_eq!(list_of(&mut other), "1,2");
    quiet(&mut other, "INSERT INTO t VALUES (3);");
    mine.query("PRAGMA journal_mode = wal").unwrap();
    mine.query("INSERT INTO t VALUES (4)").unwrap();
    assert_eq!(list_of(&mut other), "1,2,3,4");
    drop((mine, other));
    assert_end(&path, "1,2,3,4");
}

#[test]
fn the_end_of_a_transaction_needs_no_lock_for_a_read() {
    for mode in ["wal", "delete"] {
        for end in ["ROLLBACK", "COMMIT"] {
            let dir = TempDir::new("shared-end");
            let path = dir.file("a.db");
            let mut mine = Database::open(&path).unwrap();
            mine.query("BEGIN").unwrap();
            let mut other = Sqlite3::open(&path);
            other.run(&format!("PRAGMA journal_mode = {mode};"));
            quiet(&mut other, "CREATE TABLE t(a); INSERT INTO t VALUES (1);");
            other.run("PRAGMA locking_mode = exclusive;");
            quiet(&mut other, "BEGIN EXCLUSIVE; INSERT INTO t VALUES (9);");
            assert_busy(&mut mine, "CREATE TABLE u(x)");
            // The transaction has changed nothing: it ends.
            mine.query(end).unwrap();
            assert_busy(&mut mine, "SELECT a FROM t");
            drop(other);
            mine.query("BEGIN; INSERT INTO t VALUES (2); COMMIT")
                .unwrap();
            drop(mine);
            assert_end(&path, "1,2");
        }
    }
}

#[test]
fn two_commits_of_a_new_database_do_not_stop_each_other() {
    let dir = TempDir::new("shared-two-new");
    let path = dir.file("a.db");
    let (mut one, mut two) = (
        Database::open(&path).unwrap(),
        Database::open(&path).unwrap(),
    );
    one.query("BEGIN; CREATE TABLE t(a); INSERT INTO t VALUES (1)")
        .unwrap();
    two.query("BEGIN; CREATE TABLE u(a)").unwrap();
    // A reader of the file with no content stops both commits.
    std::fs::write(&path, b"").unwrap();
    let mut reader = Sqlite3::open(&path);
    quiet(&mut reader, "BEGIN; SELECT * FROM sqlite_schema;");
    assert_busy(&mut one, "COMMIT");
    assert_busy(&mut two, "COMMIT");
    drop(reader);
    one.query("COMMIT").unwrap();
    assert_busy(&mut two, "COMMIT");
    two.query("ROLLBACK").unwrap();
    assert_eq!(list(&mut two), "1");
    drop((one, two));
    assert_end(&path, "1");
}

/// A transaction that has the write lock of a file with no content keeps it
/// after a busy commit, so no other program can write before the next try.
#[test]
fn a_busy_commit_of_an_empty_file_keeps_the_write_lock() {
    let dir = TempDir::new("shared-empty-file");
    let path = dir.file("a.db");
    std::fs::write(&path, b"").unwrap();
    let mut mine = Database::open(&path).unwrap();
    mine.query("BEGIN; CREATE TABLE t(a); INSERT INTO t VALUES (1)")
        .unwrap();
    let mut reader = Sqlite3::open(&path);
    quiet(&mut reader, "BEGIN; SELECT * FROM sqlite_schema;");
    assert_busy(&mut mine, "COMMIT");
    drop(reader);
    let mut other = Database::open(&path).unwrap();
    assert_busy(&mut other, "CREATE TABLE u(a)");
    let mut program = Sqlite3::open(&path);
    assert_locked(&mut program, "CREATE TABLE u(a);");
    mine.query("COMMIT").unwrap();
    drop((mine, other, program));
    assert_end(&path, "1");
}

/// A generator of numbers (xorshift64).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// One of the connections of the random test.
enum Program {
    Mine(Box<Database>),
    Other(Sqlite3),
}

impl Program {
    fn open(kind: u64, path: &Path) -> Program {
        if kind == 0 {
            return Program::Mine(Box::new(Database::open(path).unwrap()));
        }
        let mut other = Sqlite3::open(path);
        other.run("PRAGMA wal_autocheckpoint = 20;");
        Program::Other(other)
    }

    /// Run `sql`: `false` when the database is busy.
    fn run(&mut self, sql: &str) -> bool {
        match self {
            Program::Mine(db) => match db.query(sql) {
                Ok(_) => true,
                Err(Error::Busy(_)) => false,
                Err(error) => panic!("{sql}: {error}"),
            },
            Program::Other(other) => {
                let out = other.run(&format!("{sql};"));
                assert!(out.is_empty() || out.contains("locked"), "{sql}: {out}");
                out.is_empty()
            }
        }
    }

    /// Run a checkpoint: `false` when it is busy.
    fn checkpoint(&mut self, mode: &str) -> bool {
        let sql = format!("PRAGMA wal_checkpoint = {mode}");
        match self {
            Program::Mine(db) => checkpoint(db, mode) == 0,
            Program::Other(other) => other.run(&format!("{sql};")).starts_with("0|"),
        }
    }

    fn rows(&mut self) -> Vec<(i64, i64)> {
        const ROWS: &str = "SELECT id, v FROM r ORDER BY id";
        match self {
            Program::Mine(db) => {
                let rows = db.query(ROWS).unwrap().rows;
                let int = |value: &Value| match value {
                    Value::Integer(n) => *n,
                    other => panic!("{other:?}"),
                };
                rows.iter()
                    .map(|row| (int(&row[0]), int(&row[1])))
                    .collect()
            }
            Program::Other(other) => {
                let out = other.run(&format!("{ROWS};"));
                let row = |line: &str| {
                    let (id, v) = line.split_once('|').unwrap();
                    (id.parse().unwrap(), v.parse().unwrap())
                };
                out.lines().map(row).collect()
            }
        }
    }
}

/// A program, and the state of its transaction.
struct Party {
    program: Program,
    /// The rows that the transaction sees. `None` when it has read nothing.
    sees: Option<Vec<(i64, i64)>>,
    open: bool,
    writes: bool,
}

#[test]
fn random_work_of_both_programs_is_like_the_model() {
    // Commits, reads of an old state, refused writers, full checkpoints.
    let mut counts = [0u32; 4];
    for seed in 1..=12u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let dir = TempDir::new("shared-random");
        let path = dir.file("a.db");
        reference::exec(
            &path,
            "PRAGMA page_size = 512; PRAGMA journal_mode = wal;
             CREATE TABLE r(id INTEGER PRIMARY KEY, v, pad); CREATE INDEX i ON r(v);",
        )
        .unwrap();
        let mut model: Vec<(i64, i64)> = Vec::new();
        let party = |k: u64| Party {
            program: Program::open(k % 2, &path),
            sees: None,
            open: false,
            writes: false,
        };
        let mut parties: Vec<Party> = (0..4).map(party).collect();
        for step in 0..120 {
            let context = format!("seed {seed}, step {step}");
            let at = rng.below(4) as usize;
            let busy = parties.iter().any(|p| p.writes);
            let reads = parties.iter().any(|p| p.sees.is_some());
            let me = &mut parties[at];
            match rng.below(10) {
                0 if !me.open => {
                    assert!(me.program.run("BEGIN"), "{context}");
                    me.open = true;
                }
                1 if me.open => {
                    let end = if rng.below(4) == 0 {
                        "ROLLBACK"
                    } else {
                        "COMMIT"
                    };
                    assert!(me.program.run(end), "{context}: {end}");
                    if me.writes && end == "COMMIT" {
                        model = me.sees.take().unwrap();
                        counts[0] += 1;
                    }
                    (me.sees, me.open, me.writes) = (None, false, false);
                }
                2 => {
                    // Close the program, with no end of the transaction.
                    parties.remove(at);
                    parties.push(party(rng.below(2)));
                }
                3 if !me.open => {
                    let mode = ["full", "truncate"][rng.below(2) as usize];
                    let done = me.program.checkpoint(mode);
                    // A reader of the newest state can stop it or not.
                    assert!(done || busy || reads, "{context}");
                    assert!(!done || !busy, "{context}");
                    if done {
                        // All commits are in the database file.
                        let copy = dir.file("copy.db");
                        std::fs::copy(&path, &copy).unwrap();
                        assert_eq!(Program::open(0, &copy).rows(), model, "{context}");
                        counts[3] += 1;
                    }
                }
                4 | 5 => {
                    let want = me.sees.as_ref().unwrap_or(&model).clone();
                    assert_eq!(me.program.rows(), want, "{context}");
                    counts[1] += u32::from(want != model);
                    if me.open {
                        me.sees = Some(want);
                    }
                }
                _ => {
                    let mut rows = me.sees.as_ref().unwrap_or(&model).clone();
                    let sql = if rows.len() > 4 && rng.below(3) == 0 {
                        let cut = rng.below(rows.len() as u64) as usize;
                        let from = rows[cut].0;
                        rows.truncate(cut);
                        format!("DELETE FROM r WHERE id >= {from}")
                    } else if !rows.is_empty() && rng.below(2) == 0 {
                        let by = rng.below(100) as i64;
                        rows.iter_mut().for_each(|row| row.1 += by);
                        format!("UPDATE r SET v = v + {by}")
                    } else {
                        let id = rows.last().map_or(1, |row| row.0 + 1);
                        let pad = "p".repeat(rng.below(900) as usize);
                        let new: Vec<i64> = (id..id + 1 + rng.below(6) as i64).collect();
                        rows.extend(new.iter().map(|id| (*id, id * 3)));
                        let new: Vec<String> = new
                            .iter()
                            .map(|id| format!("({id}, {}, '{pad}')", id * 3))
                            .collect();
                        format!("INSERT INTO r VALUES {}", new.join(", "))
                    };
                    let old = me.sees.as_ref().is_some_and(|sees| *sees != model);
                    let other_writes = busy && !me.writes;
                    let done = me.program.run(&sql);
                    if other_writes || (old && !me.writes) {
                        assert!(!done, "{context}: {sql}");
                    }
                    // A state that came back later can be old too.
                    let may_fail = other_writes || (me.sees.is_some() && !me.writes);
                    assert!(done || may_fail, "{context}: {sql}");
                    if !done {
                        counts[2] += 1;
                        // A refused first change of sqlite3 can keep a read
                        // or not: the transaction ends here.
                        if me.open && me.sees.is_none() {
                            assert!(me.program.run("ROLLBACK"), "{context}");
                            me.open = false;
                        }
                    } else if me.open {
                        (me.sees, me.writes) = (Some(rows), true);
                    } else {
                        model = rows;
                        counts[0] += 1;
                    }
                }
            }
        }
        drop(parties);
        let mut last = Program::open(seed % 2, &path);
        assert_eq!(last.rows(), model, "seed {seed}");
        drop(last);
        let check = reference::query(&path, "PRAGMA integrity_check;").unwrap();
        assert_eq!(check, [[Val::Text("ok".into())]], "seed {seed}");
    }
    assert!(counts.iter().all(|count| *count > 10), "{counts:?}");
}

/// Run `sql` again until the database is not busy.
fn insist(db: &mut Database, sql: &str) {
    while let Err(error) = db.query(sql) {
        assert!(matches!(error, Error::Busy(_)), "{sql}: {error}");
        std::thread::yield_now();
    }
}

#[test]
fn programs_that_work_at_the_same_moment_lose_no_commit() {
    const ROUNDS: i64 = 40;
    let dir = TempDir::new("shared-moment");
    let path = dir.file("a.db");
    // Each change keeps the sum of `v` at 1000, and adds a row to `log`.
    reference::exec(
        &path,
        "PRAGMA page_size = 512; PRAGMA journal_mode = wal;
         CREATE TABLE r(id INTEGER PRIMARY KEY, v); CREATE TABLE log(who, n, pad);
         INSERT INTO r VALUES (1, 250), (2, 250), (3, 250), (4, 250);",
    )
    .unwrap();
    let step = |who: i64, n: i64| {
        let (from, to) = (n % 4 + 1, (n + who) % 4 + 1);
        let pad = "p".repeat(400);
        [
            format!("UPDATE r SET v = v - {n} WHERE id = {from}"),
            format!("UPDATE r SET v = v + {n} WHERE id = {to}"),
            format!("INSERT INTO log VALUES ({who}, {n}, '{pad}')"),
        ]
    };
    std::thread::scope(|scope| {
        for who in [1, 2] {
            let path = &path;
            scope.spawn(move || {
                let mut db = Database::open(path).unwrap();
                for n in 0..ROUNDS {
                    // The first change takes the write lock, or it is busy.
                    insist(&mut db, "BEGIN");
                    for sql in step(who, n) {
                        insist(&mut db, &sql);
                    }
                    insist(&mut db, "COMMIT");
                    let rows = db.query("BEGIN; SELECT sum(v) FROM r").unwrap().rows;
                    assert_eq!(rows, [[Value::Integer(1000)]]);
                    let rows = db.query("SELECT sum(v) FROM r; COMMIT").unwrap().rows;
                    assert_eq!(rows, [[Value::Integer(1000)]]);
                    if n % 8 == who {
                        // Busy is a correct result.
                        let _ = db.query("PRAGMA wal_checkpoint");
                    }
                    if n % 10 == who {
                        db = Database::open(path).unwrap();
                    }
                }
            });
        }
        for who in [3, 4] {
            let path = &path;
            scope.spawn(move || {
                let open = || {
                    let mut other = Sqlite3::open(path);
                    other.run(".timeout 60000\nPRAGMA wal_autocheckpoint = 30;");
                    other
                };
                let mut other = open();
                for n in 0..ROUNDS {
                    let sql = step(who, n).join("; ");
                    quiet(&mut other, &format!("BEGIN IMMEDIATE; {sql}; COMMIT;"));
                    let sum = other.run("SELECT sum(v) FROM r;");
                    assert_eq!(sum, "1000\n");
                    if n % 9 == who {
                        other.run(".timeout 0\nPRAGMA wal_checkpoint = truncate;\n.timeout 60000");
                    }
                    if n % 10 == who {
                        other = open();
                    }
                }
            });
        }
    });
    let rows = reference::query(
        &path,
        "SELECT who, count(*), sum(n) FROM log GROUP BY who ORDER BY who;
         SELECT sum(v) FROM r; PRAGMA integrity_check;",
    )
    .unwrap();
    let mut want: Vec<Vec<Val>> = (1..=4)
        .map(|who| vec![who, ROUNDS, ROUNDS * (ROUNDS - 1) / 2])
        .map(|row| row.into_iter().map(Val::Int).collect())
        .collect();
    want.push(vec![Val::Int(1000)]);
    want.push(vec![Val::Text("ok".into())]);
    assert_eq!(rows, want);
}

#[test]
fn connections_that_open_and_close_at_the_same_moment_lose_no_commit() {
    const ROUNDS: usize = 60;
    let dir = TempDir::new("shared-closes");
    let path = dir.file("a.db");
    reference::exec(&path, "PRAGMA journal_mode = wal; CREATE TABLE t(a);").unwrap();
    // Each connection makes one commit and closes. So often the last one
    // removes the WAL files while another one comes.
    std::thread::scope(|scope| {
        for who in 0..3 {
            let path = &path;
            scope.spawn(move || {
                for n in 0..ROUNDS {
                    let sql = format!("INSERT INTO t VALUES ({})", who * 1000 + n);
                    let mut db = Database::open(path).unwrap();
                    insist(&mut db, &sql);
                }
            });
        }
        scope.spawn(|| {
            for n in 0..ROUNDS {
                let mut other = Sqlite3::open(&path);
                let sql = format!(".timeout 60000\nINSERT INTO t VALUES ({});", 9000 + n);
                quiet(&mut other, &sql);
            }
        });
    });
    let sql = "SELECT count(*), count(DISTINCT a) FROM t; PRAGMA integrity_check;";
    let count = Val::Int(4 * ROUNDS as i64);
    assert_eq!(
        reference::query(&path, sql).unwrap(),
        [vec![count.clone(), count], vec![Val::Text("ok".into())]]
    );
    assert_eq!(wal_len(&path), 0);
}

/// The sides of a test: rsqlite or sqlite3.
const SIDES: [u64; 2] = [0, 1];

fn beside(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

/// rsqlite has a database open whose file, WAL and index go away, and a new
/// database comes to the same path. `act` is the last work of rsqlite, and
/// the program `side` uses the new database. No row of it is lost.
fn replaced(side: u64, rename: bool, act: &str) {
    let context = format!("side {side}, rename {rename}, {act}");
    let (dir, path) = make("shared-replaced");
    let mut old = Database::open(&path).unwrap();
    assert_eq!(list(&mut old), "1");
    old.query("INSERT INTO t VALUES (2)").unwrap();

    let new = if rename {
        dir.file("new.db")
    } else {
        path.clone()
    };
    for suffix in ["-wal", "-shm"] {
        std::fs::rename(beside(&path, suffix), dir.file(&format!("old{suffix}"))).unwrap();
    }
    if !rename {
        std::fs::rename(&path, dir.file("old")).unwrap();
    }
    let sql = "PRAGMA journal_mode = wal; CREATE TABLE t(a); INSERT INTO t VALUES (50);";
    reference::exec(&new, sql).unwrap();
    if rename {
        std::fs::rename(&new, &path).unwrap();
    }
    let mut user = Program::open(side, &path);
    assert!(user.run("INSERT INTO t VALUES (51)"), "{context}");

    if act.is_empty() {
        drop(old);
    } else {
        let result = old.query(act);
        if act.contains("journal_mode") {
            assert!(matches!(result, Err(Error::Io(_))), "{context}: {result:?}");
        } else {
            result.unwrap();
        }
        drop(old);
    }
    assert!(wal_len(&path) > 0, "{context}");
    assert!(beside(&path, "-shm").exists(), "{context}");
    assert!(user.run("INSERT INTO t VALUES (52)"), "{context}");
    // The user is still there when the next program comes.
    let rows = reference::query(&path, "SELECT a FROM t; PRAGMA integrity_check;").unwrap();
    let mut want: Vec<Vec<Val>> = (50..=52).map(|a| vec![Val::Int(a)]).collect();
    want.push(vec![Val::Text("ok".into())]);
    assert_eq!(rows, want, "{context}");
}

#[test]
fn a_close_does_not_touch_the_files_of_a_new_database_at_the_path() {
    for side in SIDES {
        for rename in [false, true] {
            replaced(side, rename, "");
        }
    }
}

#[test]
fn a_statement_does_not_touch_the_files_of_a_new_database_at_the_path() {
    for side in SIDES {
        for act in [
            "PRAGMA wal_checkpoint(TRUNCATE)",
            "PRAGMA journal_mode = delete",
            "INSERT INTO t VALUES (3)",
        ] {
            replaced(side, true, act);
        }
    }
}

#[test]
fn a_database_file_that_is_gone_keeps_its_wal_at_the_close() {
    let (dir, path) = make("shared-gone");
    let mut db = Database::open(&path).unwrap();
    db.query("INSERT INTO t VALUES (2)").unwrap();
    std::fs::rename(&path, dir.file("moved")).unwrap();
    drop(db);
    assert!(wal_len(&path) > 0);
    std::fs::rename(dir.file("moved"), &path).unwrap();
    assert_end(&path, "1,2");
}

#[test]
fn a_wal_file_that_moves_away_loses_no_commit() {
    let (dir, path) = make("shared-wal-moved");
    let mut db = Database::open(&path).unwrap();
    db.query("INSERT INTO t VALUES (2)").unwrap();
    std::fs::rename(beside(&path, "-wal"), dir.file("moved")).unwrap();
    db.query("INSERT INTO t VALUES (3)").unwrap();
    assert_eq!(list(&mut db), "1,2,3");
    drop(db);
    assert_end(&path, "1,2,3");
}
