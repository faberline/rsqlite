//! `ALTER TABLE ... RENAME TO` and `ADD COLUMN`, compared with the reference program. Each
//! test has two files (see `write::Twins`), and both get the same statements.

use crate::differential::{same, same_error};
use crate::reference::{self, Val};
use crate::write::{check, run, Twins};
use rsqlite::{Database, Value};
use std::path::Path;

/// A table with a rowid key and a `UNIQUE` column (so an automatic index), a
/// named index on it, and a table with a name that needs quote marks.
const SETUP: &str = "CREATE TABLE Foo(a INTEGER PRIMARY KEY, b UNIQUE); \
    INSERT INTO Foo VALUES (1, 'x'), (2, 'y'); CREATE INDEX i ON Foo(b); \
    CREATE TABLE \"x y\"(c);";

/// The schema rows, with their rowid, root page and SQL text.
const ROWS: &str =
    "SELECT rowid, type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid";

fn rows(db: &Path) -> Vec<Vec<Val>> {
    reference::query(db, ROWS).unwrap()
}

/// The two files have the same schema rows, and the same rows of `tables`.
fn same_schema(twins: &Twins, tables: &[&str]) {
    assert_eq!(rows(&twins.ours), rows(&twins.theirs));
    twins.compare(tables);
}

#[test]
fn rename_gives_the_schema_rows_of_the_reference() {
    // The old name, the new name, and the new name as a table name in SQL.
    for (name, from, to, table) in [
        ("alter-foo", "Foo", "Bar", "Bar"),
        ("alter-space", "\"x y\"", "z", "z"),
        ("alter-quote", "Foo", "\"q\"\"r\"", "\"q\"\"r\""),
    ] {
        let twins = Twins::new(name, SETUP);
        assert!(twins.step(&format!("ALTER TABLE {from} RENAME TO {to}")));
        same_schema(&twins, &[table]);
    }
}

#[test]
fn the_old_name_is_gone() {
    let twins = Twins::new("alter-old-name", SETUP);
    assert!(twins.step("ALTER TABLE Foo RENAME TO Bar"));
    same_error(&twins.ours, "SELECT * FROM Foo");
}

#[test]
fn rename_errors_are_the_same_as_the_reference() {
    let twins = Twins::new("alter-errors", SETUP);
    for sql in [
        "ALTER TABLE nope RENAME TO q",
        "ALTER TABLE i RENAME TO q",
        "ALTER TABLE Foo RENAME TO \"x y\"",
        "ALTER TABLE Foo RENAME TO i",
        "ALTER TABLE Foo RENAME TO foo",
        "ALTER TABLE Foo RENAME TO sqlite_x",
        "ALTER TABLE Foo RENAME TO sqlite_schema",
        "ALTER TABLE Foo RENAME TO sqlite_master",
        "ALTER TABLE sqlite_schema RENAME TO q",
        "ALTER TABLE sqlite_master RENAME TO q",
        "ALTER TABLE sqlite_master RENAME TO Foo",
    ] {
        same_error(&twins.ours, sql);
    }
    same_schema(&twins, &["Foo", "\"x y\""]);
}

#[test]
fn an_internal_table_may_not_be_altered() {
    let twins = Twins::new(
        "alter-sequence",
        "CREATE TABLE s(a INTEGER PRIMARY KEY AUTOINCREMENT); INSERT INTO s VALUES (1)",
    );
    same_error(&twins.ours, "ALTER TABLE sqlite_sequence RENAME TO q");
}

#[test]
fn a_failed_rename_changes_nothing() {
    let twins = Twins::new("alter-failed", SETUP);
    let before = rows(&twins.ours);
    // The new name is taken by the table `x y`: both programs refuse it.
    assert!(!twins.step("ALTER TABLE Foo RENAME TO \"x y\""));
    assert_eq!(rows(&twins.ours), before);
    same_schema(&twins, &["Foo", "\"x y\""]);
}

#[test]
fn a_rename_can_be_rolled_back() {
    let twins = Twins::new("alter-rollback", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN; ALTER TABLE Foo RENAME TO Bar;").unwrap();
    let rows = db.query("SELECT count(*) FROM Bar").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(2)]]);
    db.query("ROLLBACK;").unwrap();
    let rows = db.query("SELECT count(*) FROM Foo").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(2)]]);
    let error = db.query("SELECT count(*) FROM Bar").unwrap_err();
    assert_eq!(error.to_string(), "no such table: Bar");
    drop(db);
    check(&twins.ours);
}

#[test]
fn a_database_with_a_view_is_unsupported() {
    let twins = Twins::new(
        "alter-view",
        &format!("{} CREATE VIEW v AS SELECT b FROM Foo;", SETUP),
    );
    let error = run(&twins.ours, "ALTER TABLE Foo RENAME TO Bar").unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    same_schema(&twins, &["Foo"]);
}

#[test]
fn rename_of_an_autoincrement_table_works() {
    let twins = Twins::new(
        "alter-autoincrement",
        "CREATE TABLE Foo(a INTEGER PRIMARY KEY AUTOINCREMENT, b); INSERT INTO Foo(b) VALUES (1), (2)",
    );
    assert!(twins.step("ALTER TABLE Foo RENAME TO Bar"));
    // The row of the table in sqlite_sequence has the new name, and seq 2.
    same_schema(&twins, &["Bar", "sqlite_sequence"]);
    assert!(twins.step("INSERT INTO Bar(b) VALUES (3)"));
    same(
        &twins.ours,
        &[
            "SELECT a FROM Bar ORDER BY a",
            "SELECT rowid, name, seq FROM sqlite_sequence",
        ],
    );
    // The sequence goes on under the new name: the rowid after a delete is 4.
    assert!(twins.step("DELETE FROM Bar WHERE a = 3"));
    assert!(twins.step("INSERT INTO Bar(b) VALUES (4)"));
    same(
        &twins.ours,
        &[
            "SELECT a FROM Bar ORDER BY a",
            "SELECT rowid, name, seq FROM sqlite_sequence",
        ],
    );
    twins.compare(&["Bar", "sqlite_sequence"]);
}

#[test]
fn rename_in_a_database_with_two_autoincrement_tables() {
    let twins = Twins::new(
        "alter-two-autoincrement",
        "CREATE TABLE t1(a INTEGER PRIMARY KEY AUTOINCREMENT, b); CREATE TABLE t2(a INTEGER PRIMARY KEY AUTOINCREMENT, b); CREATE TABLE p(x); INSERT INTO t1(b) VALUES (1); INSERT INTO t2(b) VALUES (2)",
    );
    assert!(twins.step("ALTER TABLE t1 RENAME TO t3"));
    assert!(twins.step("ALTER TABLE p RENAME TO p2"));
    assert!(twins.step("INSERT INTO t3(b) VALUES (9)"));
    assert!(twins.step("INSERT INTO t2(b) VALUES (9)"));
    same_schema(&twins, &["t3", "t2", "p2", "sqlite_sequence"]);
}

#[test]
fn a_reference_to_the_table_inside_its_own_text_is_renamed() {
    let twins = Twins::new(
        "alter-references",
        "CREATE TABLE c1(a, b, CHECK (c1.a > 0)); \
         CREATE TABLE c2(a, b); CREATE INDEX i2 ON c2(b) WHERE c2.b > 0; \
         CREATE TABLE c3(a INTEGER PRIMARY KEY, p REFERENCES c3(a)); \
         CREATE TABLE c4(c4, b); INSERT INTO c4 VALUES (1, 2);",
    );
    for (from, to) in [("c1", "d1"), ("c2", "d2"), ("c3", "d3"), ("c4", "d4")] {
        assert!(twins.step(&format!("ALTER TABLE {from} RENAME TO {to}")));
    }
    same_schema(&twins, &["d1", "d2", "d3", "d4"]);
}

// ---- ALTER TABLE ... ADD COLUMN ----

/// A table with an integer key, a text column, and an index on the text column.
const ADD_SETUP: &str = "CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT); \
    INSERT INTO t VALUES (1, 'x'), (2, 'y'); CREATE INDEX ib ON t(b);";

/// The same query gives the same rows in both files.
fn same_query(twins: &Twins, sql: &str) {
    let ours = reference::query(&twins.ours, sql).unwrap();
    let theirs = reference::query(&twins.theirs, sql).unwrap();
    assert_eq!(ours, theirs, "{sql}");
}

#[test]
fn add_column_without_default() {
    let twins = Twins::new("alter-add-plain", ADD_SETUP);
    assert!(twins.step("ALTER TABLE t ADD COLUMN c"));
    same_schema(&twins, &["t"]);
    same_query(&twins, "SELECT a, c FROM t ORDER BY a");
}

#[test]
fn add_column_with_defaults() {
    for (i, def) in [
        "d INTEGER DEFAULT 7",
        "d TEXT DEFAULT 'hi'",
        "d REAL DEFAULT 1",
        "d DEFAULT -3",
        "d NOT NULL DEFAULT 0",
        "\"q q\" INT DEFAULT 2",
        "d   INTEGER   DEFAULT 7",
    ]
    .into_iter()
    .enumerate()
    {
        let twins = Twins::new(&format!("alter-add-default-{i}"), ADD_SETUP);
        assert!(
            twins.step(&format!("ALTER TABLE t ADD COLUMN {def}")),
            "{def}"
        );
        same_schema(&twins, &["t"]);
    }
}

#[test]
fn new_and_old_rows() {
    let twins = Twins::new("alter-add-rows", ADD_SETUP);
    assert!(twins.step("ALTER TABLE t ADD COLUMN c INTEGER DEFAULT 7"));
    assert!(twins.step("INSERT INTO t VALUES (3, 'z', 9)"));
    assert!(twins.step("INSERT INTO t(a, b) VALUES (4, 'w')"));
    // An UPDATE of the new column of an old row, and of an old column of an old row.
    assert!(twins.step("UPDATE t SET c = c + 1 WHERE a = 1"));
    assert!(twins.step("UPDATE t SET b = 'q' WHERE a = 2"));
    assert!(twins.step("DELETE FROM t WHERE a = 2"));
    same_schema(&twins, &["t"]);
    same_query(&twins, "SELECT a, b, c FROM t WHERE c = 7 ORDER BY a");
    same_query(&twins, "SELECT count(*) FROM t WHERE c IS NULL");
    same_query(&twins, "SELECT a FROM t WHERE b = 'x'");
}

#[test]
fn add_column_errors_are_the_same_as_the_reference() {
    let twins = Twins::new(
        "alter-add-errors",
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT); INSERT INTO t VALUES (1, 'x'); \
         CREATE VIEW v AS SELECT 1 AS x;",
    );
    for sql in [
        "ALTER TABLE t ADD COLUMN b",
        "ALTER TABLE t ADD COLUMN B",
        "ALTER TABLE t ADD COLUMN c PRIMARY KEY",
        "ALTER TABLE t ADD COLUMN c INTEGER PRIMARY KEY",
        "ALTER TABLE t ADD COLUMN c UNIQUE",
        "ALTER TABLE t ADD COLUMN c NOT NULL",
        "ALTER TABLE t ADD COLUMN c DEFAULT (1+1)",
        "ALTER TABLE t ADD COLUMN c DEFAULT CURRENT_TIMESTAMP",
        "ALTER TABLE nope ADD COLUMN c",
        "ALTER TABLE sqlite_schema ADD COLUMN c",
        "ALTER TABLE v ADD COLUMN c",
    ] {
        same_error(&twins.ours, sql);
    }
    // A refused statement changes nothing.
    same_schema(&twins, &["t"]);
}

#[test]
fn add_column_with_an_existing_name_fails() {
    let twins = Twins::new("alter-add-existing", ADD_SETUP);
    let before = rows(&twins.ours);
    let error = run(&twins.ours, "ALTER TABLE t ADD COLUMN b").unwrap_err();
    assert!(
        error.to_string().contains("duplicate column name: b"),
        "{error}"
    );
    assert_eq!(rows(&twins.ours), before);
    same_schema(&twins, &["t"]);
}

#[test]
fn add_column_in_a_database_with_a_view() {
    let twins = Twins::new(
        "alter-add-view",
        "CREATE TABLE t(a); INSERT INTO t VALUES (1); CREATE VIEW v AS SELECT * FROM t;",
    );
    assert!(twins.step("ALTER TABLE t ADD COLUMN c DEFAULT 1"));
    same_schema(&twins, &["t"]);
}

#[test]
fn add_two_columns() {
    let twins = Twins::new("alter-add-two", ADD_SETUP);
    assert!(twins.step("ALTER TABLE t ADD COLUMN c"));
    assert!(twins.step("ALTER TABLE t ADD COLUMN d DEFAULT 'x'"));
    same_schema(&twins, &["t"]);
    same_query(&twins, "SELECT a, c, d FROM t ORDER BY a");
}

#[test]
fn add_column_to_an_internal_table_is_refused() {
    let twins = Twins::new(
        "alter-add-sequence",
        "CREATE TABLE s(a INTEGER PRIMARY KEY AUTOINCREMENT); INSERT INTO s VALUES (1);",
    );
    same_error(&twins.ours, "ALTER TABLE sqlite_sequence ADD COLUMN c");
    same_schema(&twins, &["s"]);
}

#[test]
fn not_null_and_expression_defaults_on_an_empty_table() {
    // The reference accepts these on a table without rows: the two errors
    // only apply when the table has a row.
    let twins = Twins::new(
        "alter-add-empty",
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT);",
    );
    assert!(twins.step("ALTER TABLE t ADD COLUMN c NOT NULL"));
    assert!(twins.step("ALTER TABLE t ADD COLUMN e DEFAULT (1+1)"));
    same_schema(&twins, &["t"]);
    assert!(twins.step("INSERT INTO t(a, b, c) VALUES (1, 'x', 5)"));
    same_query(&twins, "SELECT a, b, c, e FROM t ORDER BY a");
    // NOT NULL on `c` still holds for a new row.
    assert!(!twins.step("INSERT INTO t(a, b) VALUES (2, 'y')"));
}

#[test]
fn current_timestamp_default_on_an_empty_table_is_read_only() {
    // The reference accepts the column and the writes. rsqlite cannot
    // calculate CURRENT_TIMESTAMP, so a write to the table is unsupported.
    let twins = Twins::new(
        "alter-add-current-timestamp",
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT);",
    );
    assert!(twins.step("ALTER TABLE t ADD COLUMN d DEFAULT CURRENT_TIMESTAMP"));
    same_schema(&twins, &["t"]);
    let error = run(&twins.ours, "INSERT INTO t(a, b) VALUES (1, 'x')").unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    same_schema(&twins, &["t"]);
}
