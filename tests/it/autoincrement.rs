//! `INTEGER PRIMARY KEY AUTOINCREMENT` and the table `sqlite_sequence`,
//! compared with the reference program.

use crate::differential::{same, same_error};
use crate::reference::{self, Val};
use crate::write::{check, run, Twins};

#[test]
fn autoincrement_schema_rows_are_the_same() {
    let twins = Twins::new("ai-schema", "");
    twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)");
    let schema =
        "SELECT rowid, type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid";
    assert_eq!(
        reference::query(&twins.ours, schema).unwrap(),
        reference::query(&twins.theirs, schema).unwrap()
    );
    twins.step("CREATE TABLE u(x INTEGER PRIMARY KEY AUTOINCREMENT)");
    assert_eq!(
        reference::query(&twins.ours, schema).unwrap(),
        reference::query(&twins.theirs, schema).unwrap()
    );
    check(&twins.ours);
}

#[test]
fn rowids_never_go_back() {
    let twins = Twins::new("ai-never-back", "");
    twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)");
    twins.step("INSERT INTO t(b) VALUES ('x'), ('y'), ('z')");
    twins.step("DELETE FROM t WHERE a = 3");
    twins.step("INSERT INTO t(b) VALUES ('w')");
    same(
        &twins.ours,
        &[
            "SELECT a, b FROM t ORDER BY a",
            "SELECT name, seq FROM sqlite_sequence",
        ],
    );
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn an_explicit_rowid_raises_seq_and_a_small_one_does_not() {
    let twins = Twins::new("ai-explicit", "");
    twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)");
    twins.step("INSERT INTO t VALUES (100, 'a')");
    twins.step("INSERT INTO t VALUES (5, 'b')");
    twins.step("INSERT INTO t(b) VALUES ('c')");
    same(
        &twins.ours,
        &[
            "SELECT name, seq FROM sqlite_sequence",
            "SELECT a FROM t ORDER BY a",
        ],
    );
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn delete_of_every_row_keeps_seq() {
    let twins = Twins::new("ai-delete-all", "");
    twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)");
    twins.step("INSERT INTO t(b) VALUES ('x'), ('y')");
    twins.step("DELETE FROM t");
    twins.step("INSERT INTO t(b) VALUES ('z')");
    same(&twins.ours, &["SELECT a, b FROM t ORDER BY a"]);
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn two_tables_have_two_rows() {
    let twins = Twins::new("ai-two-tables", "");
    twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)");
    twins.step("CREATE TABLE u(x INTEGER PRIMARY KEY AUTOINCREMENT, y)");
    twins.step("INSERT INTO t(b) VALUES ('p')");
    twins.step("INSERT INTO u(y) VALUES ('q')");
    same(
        &twins.ours,
        &["SELECT name, seq FROM sqlite_sequence ORDER BY name"],
    );
    twins.compare(&["t", "u", "sqlite_sequence"]);
}

#[test]
fn sqlite_sequence_can_be_changed() {
    let twins = Twins::new("ai-change-seq", "");
    twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)");
    twins.step("INSERT INTO t(b) VALUES ('x')");
    twins.step("UPDATE sqlite_sequence SET seq = 100 WHERE name = 't'");
    twins.step("INSERT INTO t(b) VALUES ('y')");
    twins.step("DELETE FROM sqlite_sequence");
    twins.step("INSERT INTO t(b) VALUES ('z')");
    twins.step("DELETE FROM sqlite_sequence WHERE name = 't'");
    twins.step("INSERT INTO sqlite_sequence VALUES ('t', 500)");
    twins.step("INSERT INTO t(b) VALUES ('w')");
    same(&twins.ours, &["SELECT a, b FROM t ORDER BY a"]);
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn a_failed_insert_leaves_seq() {
    let twins = Twins::new("ai-failed", "");
    twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b NOT NULL)");
    twins.step("INSERT INTO t(b) VALUES ('ok')");
    assert!(!twins.step("INSERT INTO t(b) VALUES (NULL)"));
    twins.step("INSERT INTO t(b) VALUES ('next')");
    same(
        &twins.ours,
        &["SELECT * FROM sqlite_sequence ORDER BY name"],
    );
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn a_reference_file_is_read() {
    let twins = Twins::new(
        "ai-ref",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b); \
         INSERT INTO t(b) VALUES ('x'), ('y'); \
         DELETE FROM t WHERE a = 2;",
    );
    twins.step("INSERT INTO t(b) VALUES ('z')");
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn the_largest_rowid() {
    let twins = Twins::new(
        "ai-largest",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)",
    );
    twins.step("INSERT INTO t VALUES (9223372036854775807, 'x')");
    same_error(&twins.ours, "INSERT INTO t(b) VALUES ('y')");
    let rows = reference::query(&twins.ours, "SELECT count(*) FROM t").unwrap();
    assert_eq!(rows, [[Val::Int(1)]]);
    check(&twins.ours);
}

#[test]
fn autoincrement_on_another_column_fails() {
    let twins = Twins::new("ai-err", "");
    for sql in [
        "CREATE TABLE n(a INT PRIMARY KEY AUTOINCREMENT)",
        "CREATE TABLE n(a TEXT PRIMARY KEY AUTOINCREMENT)",
    ] {
        same_error(&twins.ours, sql);
        let error = run(&twins.ours, sql).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("AUTOINCREMENT is only allowed on an INTEGER PRIMARY KEY"),
            "{sql}: {error}"
        );
    }
    check(&twins.ours);
}
