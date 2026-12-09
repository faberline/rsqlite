//! The command-line program, started as a separate program.

use crate::reference::{self, TempDir};
use crate::write::check;
use std::path::Path;
use std::process::Command;

/// Start the program. Returns the exit code, the standard output and the
/// standard error output.
fn rsqlite(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_rsqlite"))
        .args(args)
        .output()
        .unwrap();
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    let code = output.status.code().unwrap();
    (code, text(&output.stdout), text(&output.stderr))
}

fn path(file: &Path) -> &str {
    file.to_str().unwrap()
}

#[test]
fn a_write_then_a_query() {
    let dir = TempDir::new("cli-write");
    let db = dir.file("new.db");
    let write = "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT);
        INSERT INTO t(n) VALUES ('one'), ('two'), (NULL);
        UPDATE t SET n = 'TWO' WHERE id = 2;
        DELETE FROM t WHERE id = 1";
    assert_eq!(
        rsqlite(&[path(&db), write]),
        (0, String::new(), String::new())
    );
    check(&db);
    let (code, out, err) = rsqlite(&[path(&db), "SELECT id, n FROM t ORDER BY id DESC"]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "3|\n2|TWO\n", ""));
}

#[test]
fn an_sql_error_and_a_wrong_use() {
    let dir = TempDir::new("cli-errors");
    let db = dir.file("e.db");
    let (code, out, err) = rsqlite(&[path(&db), "SELECT 1; SELECT * FROM nope"]);
    assert_eq!((code, out.as_str()), (1, "1\n"));
    assert_eq!(err, "Error: no such table: nope\n");
    // A statement with an error makes no file.
    assert!(!db.exists());

    let (code, _, err) = rsqlite(&[path(&db), "SELECT 1 FROM a NATURAL JOIN b"]);
    assert_eq!(
        (code, err.as_str()),
        (1, "Error: unsupported: NATURAL joins\n")
    );

    for args in [&[][..], &[path(&db)], &[path(&db), "SELECT 1", "x"]] {
        let (code, out, err) = rsqlite(args);
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(err.starts_with("usage: rsqlite "), "{err}");
    }
}

#[test]
fn the_output_is_the_output_of_the_reference_program() {
    let dir = TempDir::new("cli-same");
    let db = dir.file("s.db");
    let setup = "CREATE TABLE t(i INTEGER, s TEXT, r REAL, x);
        INSERT INTO t VALUES (1, 'one', 1.5, NULL), (-20, '', 2.0, 'a|b'), (NULL, 'three', NULL, 7),
            (9223372036854775807, 'new
line', 1e300, x'6162');";
    reference::exec(&db, setup).unwrap();
    for sql in [
        "SELECT i, s, r, x FROM t",
        "SELECT * FROM t WHERE i IS NULL; SELECT s FROM t ORDER BY s",
        "SELECT NULL, NULL; SELECT 'a', NULL, 3",
        "SELECT i FROM t WHERE i > 100 ORDER BY i LIMIT 1",
        "SELECT s FROM t WHERE i = 12345",
    ] {
        let want = reference::run_script(&db, sql).unwrap();
        assert_eq!(
            rsqlite(&[path(&db), sql]),
            (0, want, String::new()),
            "{sql}"
        );
    }
}

#[test]
fn insert_returning_prints_the_rows() {
    let dir = TempDir::new("cli-returning");
    let db = dir.file("r.db");
    let write = "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT);
        INSERT INTO t(n) VALUES ('a') RETURNING id, n";
    let (code, out, err) = rsqlite(&[path(&db), write]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "1|a\n", ""));
    check(&db);
}
