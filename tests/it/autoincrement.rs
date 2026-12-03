//! `AUTOINCREMENT` and the table `sqlite_sequence`, compared with the reference program.

use crate::differential::{same, same_error};
use crate::reference;
use crate::write::{check, Twins};
use rsqlite::{Database, Value};

const SCHEMA_ROWS: &str =
    "SELECT rowid, type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid";

#[test]
fn autoincrement_schema_rows_are_the_same() {
    let twins = Twins::new("ai-schema", "");
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert_eq!(
        reference::query(&twins.ours, SCHEMA_ROWS).unwrap(),
        reference::query(&twins.theirs, SCHEMA_ROWS).unwrap(),
    );
    assert!(twins.step("CREATE TABLE u(x INTEGER PRIMARY KEY AUTOINCREMENT)"));
    assert_eq!(
        reference::query(&twins.ours, SCHEMA_ROWS).unwrap(),
        reference::query(&twins.theirs, SCHEMA_ROWS).unwrap(),
    );
    check(&twins.ours);
}

#[test]
fn rowids_never_go_back() {
    let twins = Twins::new("ai-rowids", "");
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('x'), ('y'), ('z')"));
    assert!(twins.step("DELETE FROM t WHERE a = 3"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('w')"));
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
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert!(twins.step("INSERT INTO t VALUES (100, 'a')"));
    assert!(twins.step("INSERT INTO t VALUES (5, 'b')"));
    assert!(twins.step("INSERT INTO t VALUES (NULL, 'c')"));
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
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('x'), ('y')"));
    assert!(twins.step("DELETE FROM t"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('z')"));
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
fn two_tables_have_two_rows() {
    let twins = Twins::new("ai-two", "");
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert!(twins.step("CREATE TABLE u(x INTEGER PRIMARY KEY AUTOINCREMENT, y)"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('x')"));
    assert!(twins.step("INSERT INTO u(y) VALUES ('y')"));
    same(
        &twins.ours,
        &["SELECT name, seq FROM sqlite_sequence ORDER BY name"],
    );
    twins.compare(&["t", "u", "sqlite_sequence"]);
}

#[test]
fn sqlite_sequence_can_be_changed() {
    let twins = Twins::new("ai-change", "");
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('x')"));
    assert!(twins.step("UPDATE sqlite_sequence SET seq = 100 WHERE name = 't'"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('y')"));
    assert!(twins.step("DELETE FROM sqlite_sequence"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('z')"));
    assert!(twins.step("DELETE FROM sqlite_sequence"));
    assert!(twins.step("INSERT INTO sqlite_sequence VALUES ('t', 500)"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('w')"));
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn a_failed_insert_leaves_seq() {
    let twins = Twins::new("ai-failed", "");
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b NOT NULL)"));
    assert!(!twins.step("INSERT INTO t(b) VALUES (NULL)"));
    same(&twins.ours, &["SELECT * FROM sqlite_sequence"]);
    assert!(twins.step("INSERT INTO t(b) VALUES ('x')"));
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn a_reference_file_is_read() {
    let setup = "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b); \
                 INSERT INTO t(b) VALUES ('x'), ('y'); \
                 DELETE FROM t WHERE a = 2;";
    let twins = Twins::new("ai-ref", setup);
    assert!(twins.step("INSERT INTO t(b) VALUES ('z')"));
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn the_largest_rowid() {
    let twins = Twins::new("ai-largest", "");
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert!(twins.step("INSERT INTO t VALUES (9223372036854775807, 'x')"));
    same_error(&twins.ours, "INSERT INTO t(b) VALUES ('y')");
}

#[test]
fn autoincrement_on_another_column_fails() {
    let twins = Twins::new("ai-err", "");
    for sql in [
        "CREATE TABLE n(a INT PRIMARY KEY AUTOINCREMENT)",
        "CREATE TABLE n(a TEXT PRIMARY KEY AUTOINCREMENT)",
    ] {
        same_error(&twins.ours, sql);
    }
}

#[test]
fn a_seq_that_is_not_an_integer_counts_as_zero() {
    let twins = Twins::new("ai-text-seq", "");
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('x')"));
    assert!(twins.step("UPDATE sqlite_sequence SET seq = 'abc' WHERE name = 't'"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('y')"));
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn drop_table_of_an_autoincrement_table_works() {
    let twins = Twins::new(
        "ai-drop",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b); CREATE TABLE keep(x); INSERT INTO t(b) VALUES ('x'), ('y'); INSERT INTO keep VALUES (1)",
    );
    assert!(twins.step("DROP TABLE t"));
    // The row of `t` goes; `sqlite_sequence` stays, also when it is empty.
    same(
        &twins.ours,
        &[
            "SELECT name, seq FROM sqlite_sequence",
            "SELECT count(*) FROM sqlite_schema WHERE name = 'sqlite_sequence'",
        ],
    );
    twins.compare(&["keep", "sqlite_sequence"]);
}

#[test]
fn drop_and_create_again_starts_at_one() {
    let twins = Twins::new(
        "ai-drop-again",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b); INSERT INTO t(b) VALUES ('x'), ('y')",
    );
    assert!(twins.step("DROP TABLE t"));
    assert!(twins.step("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('n')"));
    same(
        &twins.ours,
        &["SELECT a FROM t", "SELECT name, seq FROM sqlite_sequence"],
    );
    let mut db = Database::open(&twins.ours).unwrap();
    let rows = db.query("SELECT a FROM t").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)]]);
    drop(db);
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn drop_matches_the_table_name_without_case() {
    let twins = Twins::new(
        "ai-drop-case",
        "CREATE TABLE Tt(a INTEGER PRIMARY KEY AUTOINCREMENT, b); INSERT INTO Tt(b) VALUES (1)",
    );
    assert!(twins.step("DROP TABLE tT"));
    twins.compare(&["sqlite_sequence"]);
}

#[test]
fn drop_with_two_autoincrement_tables_keeps_the_other_row() {
    let twins = Twins::new(
        "ai-drop-two",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b); CREATE TABLE u(a INTEGER PRIMARY KEY AUTOINCREMENT, b); INSERT INTO t(b) VALUES (1); INSERT INTO u(b) VALUES (2), (3)",
    );
    assert!(twins.step("DROP TABLE t"));
    same(&twins.ours, &["SELECT name, seq FROM sqlite_sequence"]);
    twins.compare(&["u", "sqlite_sequence"]);
}

#[test]
fn dropping_the_sequence_table_fails_like_the_reference() {
    let twins = Twins::new(
        "ai-drop-sequence",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b); INSERT INTO t(b) VALUES ('x')",
    );
    same_error(&twins.ours, "DROP TABLE sqlite_sequence");
    same(&twins.ours, &["SELECT name, seq FROM sqlite_sequence"]);
    check(&twins.ours);
}

#[test]
fn drop_table_of_a_plain_table_still_works_next_to_sequence() {
    let twins = Twins::new(
        "ai-drop-plain",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b); CREATE TABLE u(x); INSERT INTO t(b) VALUES ('x')",
    );
    assert!(twins.step("DROP TABLE u"));
    twins.compare(&["t", "sqlite_sequence"]);
}

#[test]
fn add_column_on_an_autoincrement_table_works() {
    let twins = Twins::new(
        "ai-add-column",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b); INSERT INTO t(b) VALUES ('x')",
    );
    assert!(twins.step("ALTER TABLE t ADD COLUMN c DEFAULT 5"));
    assert!(twins.step("INSERT INTO t(b) VALUES ('y')"));
    twins.compare(&["t", "sqlite_sequence"]);
}
