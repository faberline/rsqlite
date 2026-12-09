//! `INSERT ... RETURNING`, compared with the reference program: the rows and
//! the error of each statement. The test files are compared after each one.

use crate::differential::rsqlite_rows;
use crate::reference;
use crate::write::Twins;

const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER DEFAULT 7, b TEXT); \
CREATE TABLE s(x); INSERT INTO s VALUES (1), (2); INSERT INTO t VALUES (1, 1, 'one');";

/// Run `sql` in both files. The rows must be equal, or both must give an error.
fn same_rows(twins: &Twins, sql: &str) {
    let ours = rsqlite_rows(&twins.ours, sql);
    let theirs = reference::query(&twins.theirs, sql);
    assert_eq!(ours.is_ok(), theirs.is_ok(), "{sql}: {ours:?} / {theirs:?}");
    if let (Ok(ours), Ok(theirs)) = (&ours, &theirs) {
        assert_eq!(ours, theirs, "{sql}");
    }
}

#[test]
fn one_row_and_many_rows() {
    let twins = Twins::new("returning_rows", SETUP);
    same_rows(&twins, "INSERT INTO t(b) VALUES ('two') RETURNING id, a, b");
    same_rows(
        &twins,
        "INSERT INTO t(b) VALUES ('three'), ('four') RETURNING *",
    );
    twins.compare(&["t", "s"]);
}

#[test]
fn insert_select_and_default_values() {
    let twins = Twins::new("returning_select", SETUP);
    same_rows(&twins, "INSERT INTO t(a) SELECT x FROM s RETURNING id, a");
    same_rows(&twins, "INSERT INTO t DEFAULT VALUES RETURNING a");
    twins.compare(&["t", "s"]);
}

#[test]
fn aliases_expressions_and_rowid() {
    let twins = Twins::new("returning_expr", SETUP);
    same_rows(
        &twins,
        "INSERT INTO t(b) VALUES ('x') RETURNING a + 1 AS next, rowid, id * 10",
    );
    twins.compare(&["t"]);
}

#[test]
fn affinity_and_defaults_are_applied() {
    let twins = Twins::new("returning_affinity", SETUP);
    same_rows(
        &twins,
        "INSERT INTO t(id, a) VALUES (9, '5') RETURNING a, typeof(a)",
    );
    twins.compare(&["t"]);
}

#[test]
fn or_ignore_and_or_replace() {
    let twins = Twins::new("returning_conflict", SETUP);
    same_rows(
        &twins,
        "INSERT OR IGNORE INTO t VALUES (1, 5, 'dup'), (2, 6, 'new') RETURNING id, b",
    );
    same_rows(
        &twins,
        "INSERT OR REPLACE INTO t VALUES (2, 8, 'again') RETURNING id, a, b",
    );
    twins.compare(&["t"]);
}

#[test]
fn an_error_gives_no_rows_and_changes_nothing() {
    let twins = Twins::new("returning_error", SETUP);
    same_rows(
        &twins,
        "INSERT INTO t VALUES (3, 3, 'ok'), (1, 1, 'dup') RETURNING id",
    );
    twins.compare(&["t"]);
}

#[test]
fn table_wildcard_aggregate_and_window_give_the_errors_of_the_reference() {
    let twins = Twins::new("returning_refused", SETUP);
    same_rows(&twins, "INSERT INTO t(b) VALUES ('z') RETURNING t.*");
    same_rows(&twins, "INSERT INTO t(b) VALUES ('z') RETURNING count(*)");
    same_rows(
        &twins,
        "INSERT INTO t(b) VALUES ('z') RETURNING row_number() OVER ()",
    );
    twins.compare(&["t"]);
}

#[test]
fn a_subquery_in_returning_is_unsupported_here() {
    // The reference runs it; rsqlite does not yet, as with the other statements.
    let twins = Twins::new("returning_subquery", SETUP);
    let error = rsqlite_rows(
        &twins.ours,
        "INSERT INTO t(b) VALUES ('z') RETURNING (SELECT max(x) FROM s)",
    )
    .unwrap_err();
    assert!(error.starts_with("unsupported"), "{error}");
    twins.compare(&["t"]);
}
