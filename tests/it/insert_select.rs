//! `INSERT ... SELECT`, compared with the reference program: a copy of a
//! table, a column list, the same table as source, `WHERE`, `ORDER BY`,
//! `LIMIT`, `GROUP BY`, a join, a wrong number of columns, and an error that
//! changes nothing.

use crate::write::{run, Twins};

const SETUP: &str = "CREATE TABLE src(id INTEGER PRIMARY KEY, a INTEGER, b TEXT, c REAL);\
    INSERT INTO src VALUES (1, 10, 'x', 1.5), (2, 20, 'y', NULL), (3, 30, 'z', 3.5), \
    (4, 40, NULL, 4.5), (5, 50, 'x', 5.5);";

#[test]
fn copy_of_a_table() {
    let twins = Twins::new("insert-select-copy", SETUP);
    assert!(twins.step("CREATE TABLE dst(id INTEGER PRIMARY KEY, a INTEGER, b TEXT, c REAL)"));
    assert!(twins.step("INSERT INTO dst SELECT * FROM src"));
    assert!(twins.step("INSERT INTO dst SELECT id + 10, a, b, c FROM src"));
    twins.compare(&["src", "dst"]);
}

#[test]
fn column_list() {
    let twins = Twins::new("insert-select-columns", SETUP);
    assert!(twins
        .step("CREATE TABLE dst(id INTEGER PRIMARY KEY, a INTEGER, b TEXT DEFAULT 'd', c REAL)"));
    assert!(twins.step("INSERT INTO dst(a, b) SELECT a, b FROM src"));
    assert!(twins.step("INSERT INTO dst(c, a) SELECT c, a + 1 FROM src WHERE id < 3"));
    assert!(twins.step("INSERT INTO dst(rowid, a) SELECT id + 100, a FROM src"));
    twins.compare(&["dst"]);
}

#[test]
fn insert_from_the_same_table() {
    let twins = Twins::new("insert-select-same", SETUP);
    // The rows are read first, so the copy stops after one pass.
    assert!(twins.step("INSERT INTO src(a, b, c) SELECT a, b, c FROM src"));
    twins.compare(&["src"]);
    assert!(twins.step("INSERT INTO src(a) SELECT a FROM src WHERE a > 30"));
    twins.compare(&["src"]);
}

#[test]
fn where_order_by_limit_group_by_and_join() {
    let twins = Twins::new("insert-select-clauses", SETUP);
    assert!(twins.step("CREATE TABLE dst(a INTEGER, b TEXT)"));
    assert!(twins.step("INSERT INTO dst SELECT a, b FROM src WHERE a >= 20 ORDER BY a DESC"));
    assert!(twins.step("INSERT INTO dst SELECT a, b FROM src ORDER BY b, a LIMIT 3 OFFSET 1"));
    assert!(twins.step("INSERT INTO dst SELECT count(*), max(b) FROM src GROUP BY b"));
    assert!(twins.step("INSERT INTO dst SELECT s.a, t.b FROM src s JOIN src t ON t.id = s.id + 1"));
    assert!(twins.step("INSERT INTO dst SELECT 7, 'k'"));
    twins.compare(&["dst"]);
}

#[test]
fn a_wrong_number_of_columns_is_an_error() {
    let twins = Twins::new("insert-select-count", SETUP);
    assert!(twins.step("CREATE TABLE dst(a, b)"));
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
    let twins = Twins::new("insert-select-atomic", SETUP);
    assert!(twins.step("CREATE TABLE dst(a INTEGER PRIMARY KEY, b TEXT NOT NULL)"));
    assert!(twins.step("INSERT INTO dst VALUES (3, 'keep')"));
    // Row 3 of `dst` exists: the first two rows must not stay.
    assert!(!twins.step("INSERT INTO dst SELECT id, b FROM src"));
    // Row 4 of `src` has a NULL `b`: the rows before it must not stay.
    assert!(!twins.step("INSERT INTO dst SELECT id + 10, b FROM src"));
    twins.compare(&["dst"]);
}

#[test]
fn a_check_and_an_index_apply_to_each_row() {
    let twins = Twins::new("insert-select-check", SETUP);
    assert!(twins.step("CREATE TABLE dst(a INTEGER, b TEXT, CHECK (a < 45))"));
    assert!(twins.step("CREATE INDEX dst_a ON dst(a)"));
    assert!(twins.step("INSERT INTO dst SELECT a, b FROM src WHERE a < 45"));
    assert!(!twins.step("INSERT INTO dst SELECT a, b FROM src"));
    twins.compare(&["dst"]);
    crate::differential::same(&twins.ours, &["SELECT b FROM dst WHERE a = 20"]);
}

#[test]
fn an_empty_select_changes_nothing() {
    let twins = Twins::new("insert-select-empty", SETUP);
    assert!(twins.step("CREATE TABLE dst(a INTEGER, b TEXT)"));
    assert!(twins.step("INSERT INTO dst SELECT a, b FROM src WHERE a > 1000"));
    twins.compare(&["dst"]);
}
