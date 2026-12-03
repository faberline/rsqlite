//! `INSERT INTO t [(columns)] SELECT ...`, compared with the reference program.

use crate::write::{run, Twins};

/// The source table that each test copies from.
const SRC: &str = "CREATE TABLE src(id INTEGER PRIMARY KEY, a INTEGER, b TEXT, c REAL); \
INSERT INTO src VALUES (1, 10, 'x', 1.5), (2, 20, 'y', NULL), (3, 30, 'z', 3.5), \
(4, 40, NULL, 4.5), (5, 50, 'x', 5.5);";

/// The source table followed by `rest`, run on both files.
fn with_src(rest: &str) -> String {
    format!("{SRC}{rest}")
}

#[test]
fn copy_of_a_table() {
    let twins = Twins::new(
        "insert_select_copy",
        &with_src("CREATE TABLE dst(id INTEGER PRIMARY KEY, a INTEGER, b TEXT, c REAL);"),
    );
    assert!(twins.step("INSERT INTO dst SELECT * FROM src"));
    assert!(twins.step("INSERT INTO dst SELECT id + 10, a, b, c FROM src"));
    twins.compare(&["src", "dst"]);
}

#[test]
fn column_list() {
    let twins = Twins::new(
        "insert_select_columns",
        &with_src(
            "CREATE TABLE dst(id INTEGER PRIMARY KEY, a INTEGER, b TEXT DEFAULT 'd', c REAL);",
        ),
    );
    assert!(twins.step("INSERT INTO dst(a, b) SELECT a, b FROM src"));
    assert!(twins.step("INSERT INTO dst(c, a) SELECT c, a + 1 FROM src WHERE id < 3"));
    assert!(twins.step("INSERT INTO dst(rowid, a) SELECT id + 100, a FROM src"));
    twins.compare(&["dst"]);
}

#[test]
fn insert_from_the_same_table() {
    let twins = Twins::new("insert_select_same_table", SRC);
    // Each row of the old table is copied once: 5 rows become 10 rows.
    assert!(twins.step("INSERT INTO src(a, b, c) SELECT a, b, c FROM src"));
    twins.compare(&["src"]);
    assert!(twins.step("INSERT INTO src(a) SELECT a FROM src WHERE a > 30"));
    twins.compare(&["src"]);
}

#[test]
fn where_order_by_and_limit() {
    let twins = Twins::new(
        "insert_select_where",
        &with_src("CREATE TABLE dst(a INTEGER, b TEXT);"),
    );
    assert!(twins.step("INSERT INTO dst SELECT a, b FROM src WHERE a >= 20 ORDER BY a DESC"));
    assert!(twins.step("INSERT INTO dst SELECT a, b FROM src ORDER BY b, a LIMIT 3 OFFSET 1"));
    assert!(twins.step("INSERT INTO dst SELECT count(*), max(b) FROM src GROUP BY b"));
    assert!(twins.step("INSERT INTO dst SELECT s.a, t.b FROM src s JOIN src t ON t.id = s.id + 1"));
    assert!(twins.step("INSERT INTO dst SELECT 7, 'k'"));
    // The rowids show the order that the SELECT gave.
    twins.compare(&["dst"]);
}

#[test]
fn wrong_column_count() {
    let twins = Twins::new("insert_select_count", &with_src("CREATE TABLE dst(a, b);"));
    assert!(!twins.step("INSERT INTO dst SELECT a FROM src"));
    assert!(!twins.step("INSERT INTO dst SELECT a, b, c FROM src"));
    assert!(!twins.step("INSERT INTO dst(a) SELECT a, b FROM src"));
    assert!(!twins.step("INSERT INTO dst(a, b) SELECT a FROM src"));
    assert!(!twins.step("INSERT INTO dst SELECT * FROM src"));
    let error = run(&twins.ours, "INSERT INTO dst SELECT a FROM src")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("table dst has 2 columns but 1 values were supplied"),
        "{error}"
    );
    twins.compare(&["dst"]);
}

#[test]
fn an_error_changes_nothing() {
    let twins = Twins::new(
        "insert_select_error",
        &with_src("CREATE TABLE dst(a INTEGER PRIMARY KEY, b TEXT NOT NULL); INSERT INTO dst VALUES (3, 'keep');"),
    );
    // Row 3 of `src` has the rowid 3 that `dst` already has.
    assert!(!twins.step("INSERT INTO dst SELECT id, b FROM src"));
    // Row 4 of `src` has a NULL `b`.
    assert!(!twins.step("INSERT INTO dst SELECT id + 10, b FROM src"));
    twins.compare(&["dst"]);
}

#[test]
fn with_index_and_check() {
    let twins = Twins::new(
        "insert_select_index",
        &with_src(
            "CREATE TABLE dst(a INTEGER, b TEXT, CHECK (a < 45)); CREATE INDEX dst_a ON dst(a);",
        ),
    );
    assert!(twins.step("INSERT INTO dst SELECT a, b FROM src WHERE a < 45"));
    // Row 5 of `src` has a = 50, which the CHECK refuses.
    assert!(!twins.step("INSERT INTO dst SELECT a, b FROM src"));
    twins.compare(&["dst"]);
    crate::differential::same(&twins.ours, &["SELECT b FROM dst WHERE a = 20"]);
}

#[test]
fn empty_select() {
    let twins = Twins::new("insert_select_empty", &with_src("CREATE TABLE dst(a, b);"));
    assert!(twins.step("INSERT INTO dst SELECT a, b FROM src WHERE a > 1000"));
    twins.compare(&["dst"]);
}
