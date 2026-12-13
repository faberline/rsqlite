//! A database path that is a link: the programs that open the link and the
//! real path use the same journal, WAL and locks. The tests of the places of
//! the files are in `src/storage/tests_link.rs`.

use crate::reference::{self, Sqlite3, TempDir, Val};
use rsqlite::{Database, Error};
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::Command;

/// A folder with `real/a.db` (a table `t` with the row 1, in WAL mode when
/// `wal` is true) and `links/b.db`, a link to it.
fn make(name: &str, wal: bool) -> (TempDir, PathBuf, PathBuf) {
    let dir = TempDir::new(name);
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("real")).unwrap();
    std::fs::create_dir(root.join("links")).unwrap();
    let real = root.join("real/a.db");
    let mode = if wal {
        "PRAGMA journal_mode = wal;"
    } else {
        ""
    };
    let sql = format!("{mode} CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    reference::exec(&real, &sql).unwrap();
    let link = root.join("links/b.db");
    symlink("../real/a.db", &link).unwrap();
    (dir, real, link)
}

fn count(db: &mut Database) -> String {
    let rows = db.query("SELECT group_concat(a) FROM t").unwrap().rows;
    format!("{:?}", rows[0][0])
}

fn rows_of_reference(path: &std::path::Path) -> Vec<Vec<Val>> {
    reference::query(path, "SELECT a FROM t ORDER BY a;").unwrap()
}

fn ints(values: &[i64]) -> Vec<Vec<Val>> {
    values.iter().map(|v| vec![Val::Int(*v)]).collect()
}

#[test]
fn rsqlite_writes_through_the_link_and_the_reference_reads_the_real_path() {
    for wal in [false, true] {
        let (_dir, real, link) = make("link-rs-writes", wal);
        let mut db = Database::open(&link).unwrap();
        db.query("INSERT INTO t VALUES (2)").unwrap();
        // The WAL has the new row while rsqlite has the database open.
        assert_eq!(
            rows_of_reference_when_free(&real, db),
            ints(&[1, 2]),
            "{wal}"
        );
    }
}

/// Close `db`, then read the real path with the reference.
fn rows_of_reference_when_free(real: &std::path::Path, db: Database) -> Vec<Vec<Val>> {
    drop(db);
    rows_of_reference(real)
}

#[test]
fn the_reference_writes_through_the_link_and_rsqlite_reads_the_real_path() {
    for wal in [false, true] {
        let (_dir, real, link) = make("link-ref-writes", wal);
        reference::exec(&link, "INSERT INTO t VALUES (2);").unwrap();
        let mut db = Database::open(&real).unwrap();
        assert_eq!(count(&mut db), "Text(\"1,2\")", "{wal}");
    }
}

#[test]
fn two_handles_of_one_process_take_turns_through_the_link_and_the_real_path() {
    for wal in [false, true] {
        let (_dir, real, link) = make("link-handles", wal);
        let mut by_link = Database::open(&link).unwrap();
        let mut by_real = Database::open(&real).unwrap();
        by_link.query("INSERT INTO t VALUES (2)").unwrap();
        assert_eq!(count(&mut by_real), "Text(\"1,2\")", "{wal}");
        by_real.query("INSERT INTO t VALUES (3)").unwrap();
        assert_eq!(count(&mut by_link), "Text(\"1,2,3\")", "{wal}");
        by_link.query("INSERT INTO t VALUES (4)").unwrap();
        by_real.query("INSERT INTO t VALUES (5)").unwrap();
        assert_eq!(count(&mut by_link), "Text(\"1,2,3,4,5\")", "{wal}");
    }
}

#[test]
fn a_write_through_the_real_path_is_busy_while_the_link_writes() {
    for wal in [false, true] {
        let (_dir, real, link) = make("link-busy", wal);
        let mut by_link = Database::open(&link).unwrap();
        let mut by_real = Database::open(&real).unwrap();
        by_link.query("BEGIN").unwrap();
        by_link.query("INSERT INTO t VALUES (2)").unwrap();
        let error = by_real.query("INSERT INTO t VALUES (3)").unwrap_err();
        assert!(matches!(error, Error::Busy(_)), "{wal}: {error}");
        by_link.query("COMMIT").unwrap();
        by_real.query("INSERT INTO t VALUES (3)").unwrap();
        // And the other way.
        by_real.query("BEGIN").unwrap();
        by_real.query("INSERT INTO t VALUES (4)").unwrap();
        let error = by_link.query("INSERT INTO t VALUES (5)").unwrap_err();
        assert!(matches!(error, Error::Busy(_)), "{wal}: {error}");
        by_real.query("COMMIT").unwrap();
        assert_eq!(count(&mut by_link), "Text(\"1,2,3,4\")", "{wal}");
    }
}

#[test]
fn two_processes_take_turns_through_the_link_and_the_real_path() {
    let program = env!("CARGO_BIN_EXE_rsqlite");
    for wal in [false, true] {
        let (_dir, real, link) = make("link-processes", wal);
        let run = |path: &std::path::Path, sql: &str| {
            let output = Command::new(program).arg(path).arg(sql).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        run(&link, "INSERT INTO t VALUES (2)");
        assert_eq!(run(&real, "SELECT a FROM t ORDER BY a"), "1\n2\n", "{wal}");
        run(&real, "INSERT INTO t VALUES (3)");
        assert_eq!(
            run(&link, "SELECT a FROM t ORDER BY a"),
            "1\n2\n3\n",
            "{wal}"
        );
        // The reference reads what the programs wrote, by the link too.
        assert_eq!(rows_of_reference(&link), ints(&[1, 2, 3]), "{wal}");
    }
}

#[test]
fn a_program_that_has_the_wal_open_shares_it_through_the_link() {
    let (_dir, real, link) = make("link-wal-shared", true);
    // The reference reads the real path: it has the WAL open until it closes.
    let mut other = Sqlite3::open(&real);
    assert_eq!(other.run("SELECT count(*) FROM t;"), "1\n");
    let mut mine = Database::open(&link).unwrap();
    assert_eq!(count(&mut mine), "Text(\"1\")");
    mine.query("INSERT INTO t VALUES (2)").unwrap();
    assert_eq!(other.run("SELECT count(*) FROM t;"), "2\n");
    drop(other);
    // The other way: rsqlite has a transaction through the link, and the
    // reference opens the WAL by the real path.
    mine.query("BEGIN").unwrap();
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    let mut other = Sqlite3::open(&real);
    assert_eq!(other.run("SELECT count(*) FROM t;"), "2\n");
    let out = other.run("INSERT INTO t VALUES (9);");
    assert!(out.contains("database is locked"), "{out}");
    mine.query("COMMIT").unwrap();
    assert_eq!(other.run("SELECT count(*) FROM t;"), "3\n");
    drop(other);
    assert_eq!(rows_of_reference(&real), ints(&[1, 2, 3]));
}
