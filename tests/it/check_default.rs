//! Expression defaults and `CHECK` constraints, compared with the reference
//! program. Each statement must be accepted by both, or refused by both with
//! the same message, and a refused statement changes nothing.

use crate::write::Twins;

#[test]
fn defaults_that_are_expressions() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a DEFAULT (1+2), b TEXT DEFAULT ('x' || 'y'), c INTEGER DEFAULT (abs(-5)), d DEFAULT (2*3) NOT NULL);";
    let twins = Twins::new("check-default-expr", setup);
    assert!(twins.step("INSERT INTO t(id) VALUES (1)"));
    assert!(twins.step("INSERT INTO t DEFAULT VALUES"));
    assert!(twins.step("INSERT INTO t(id, a) VALUES (10, 7)"));
    // An explicit NULL is not the default: `a` stays NULL.
    assert!(twins.step("INSERT INTO t(id, a) VALUES (11, NULL)"));
    twins.compare(&["t"]);
}

#[test]
fn a_default_that_names_a_column_is_refused_like_the_reference() {
    let twins = Twins::new("check-default-column", "");
    assert!(!twins.step("CREATE TABLE n(a, b DEFAULT (a))"));
    twins.compare(&[]);
}

#[test]
fn a_default_expression_gives_each_row_its_value() {
    // `random()` is not in rsqlite, so the expression is a constant that
    // needs a calculation.
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, r DEFAULT (abs(-7) * 2));";
    let twins = Twins::new("check-default-each-row", setup);
    assert!(twins.step("INSERT INTO t DEFAULT VALUES"));
    assert!(twins.step("INSERT INTO t DEFAULT VALUES"));
    twins.compare(&["t"]);
}

#[test]
fn a_column_check() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER CHECK (a > 0), b TEXT CONSTRAINT bshort CHECK (length(b) < 4));";
    let twins = Twins::new("check-column", setup);
    assert!(twins.step("INSERT INTO t VALUES (1, 5, 'ab')"));
    assert!(!twins.step("INSERT INTO t VALUES (2, 0, 'ab')"));
    assert!(!twins.step("INSERT INTO t VALUES (3, 5, 'abcdef')"));
    // NULL passes a CHECK.
    assert!(twins.step("INSERT INTO t VALUES (4, NULL, NULL)"));
    // One refused row in a multi-row INSERT: row 5 is not there either.
    assert!(!twins.step("INSERT INTO t VALUES (5, 1, 'a'), (6, -1, 'a')"));
    assert!(!twins.step("UPDATE t SET a = -3 WHERE id = 1"));
    assert!(twins.step("UPDATE t SET a = 9 WHERE id = 1"));
    assert!(!twins.step("UPDATE t SET b = 'toolong' WHERE id = 1"));
    assert!(twins.step("DELETE FROM t WHERE id = 4"));
    twins.compare(&["t"]);
}

#[test]
fn a_table_check_and_the_rowid() {
    let setup = "CREATE TABLE u(id INTEGER PRIMARY KEY, x, y, CHECK (x < y), CONSTRAINT idpos CHECK (id > 0));";
    let twins = Twins::new("check-table-rowid", setup);
    assert!(twins.step("INSERT INTO u VALUES (1, 1, 2)"));
    assert!(!twins.step("INSERT INTO u VALUES (2, 3, 2)"));
    assert!(!twins.step("INSERT INTO u VALUES (-1, 1, 2)"));
    // The new rowid is 2, and the check on `id` sees it.
    assert!(twins.step("INSERT INTO u(x, y) VALUES (1, 2)"));
    assert!(!twins.step("UPDATE u SET id = 0 WHERE id = 1"));
    assert!(twins.step("UPDATE u SET id = 7 WHERE id = 1"));
    twins.compare(&["u"]);
}

#[test]
fn check_and_not_null_and_unique_come_in_the_reference_order() {
    let setup = "CREATE TABLE v(a INTEGER PRIMARY KEY, b NOT NULL CHECK (b > 0), c UNIQUE);";
    let twins = Twins::new("check-order", setup);
    assert!(twins.step("INSERT INTO v VALUES (1, 1, 1)"));
    // NOT NULL first.
    assert!(!twins.step("INSERT INTO v VALUES (2, NULL, 1)"));
    // CHECK before the UNIQUE conflict on `c`.
    assert!(!twins.step("INSERT INTO v VALUES (3, -1, 1)"));
    assert!(!twins.step("INSERT INTO v VALUES (4, 1, 1)"));
    twins.compare(&["v"]);
}

#[test]
fn a_check_can_use_the_text_a_check_has() {
    let twins = Twins::new("check-text", "CREATE TABLE w(a, CHECK (  (a + 1) > 1  ));");
    assert!(!twins.step("INSERT INTO w VALUES (0)"));
    twins.compare(&["w"]);
}

#[test]
fn a_check_that_names_a_missing_column_or_an_aggregate_is_refused_at_create() {
    // The reference resolves a CHECK when it makes the table. A bad CHECK
    // must not make a schema that SQLite then cannot open.
    let twins = Twins::new("check-create-names", "");
    assert!(!twins.step("CREATE TABLE n(a CHECK (b > 0))"));
    assert!(!twins.step("CREATE TABLE n(a, CHECK (x.a > 0))"));
    assert!(!twins.step("CREATE TABLE n(a, CHECK (count(a) > 0))"));
    assert!(twins.step("CREATE TABLE n(a CHECK (n.a > 0))"));
    twins.compare(&["n"]);
}
