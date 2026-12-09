//! `INSERT ... RETURNING`, `UPDATE ... RETURNING` and `DELETE ... RETURNING`,
//! compared with the reference program. Each test has
//! two files that get the same statements (see `write::Twins`); the rows and
//! the column names of rsqlite must be those of the reference program.

use crate::differential::{rsqlite_rows, same_error};
use crate::reference::{self, Val};
use crate::write::Twins;
use rsqlite::Database;

/// A table with a rowid key, a unique column, a default and a real column.
const SETUP: &str =
    "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER UNIQUE, b TEXT DEFAULT 'd', c REAL); \
    INSERT INTO t VALUES (1, 10, 'x', 1.5);";

/// The rows of `sql` in rsqlite and in the reference program must be equal.
/// `twins.ours` runs the statement in rsqlite and `twins.theirs` in the
/// reference program, so both files change in the same way.
fn same_rows(twins: &Twins, sql: &str) -> Vec<Vec<Val>> {
    let want = reference::query(&twins.theirs, sql).unwrap();
    let got = rsqlite_rows(&twins.ours, sql).unwrap();
    assert_eq!(got, want, "{sql}");
    got
}

/// The names of the result columns: the reference program names them in
/// `twins.theirs` and rsqlite in `twins.ours`. The statement must give at
/// least one row, because the reference program prints no names without one.
fn same_names(twins: &Twins, sql: &str) {
    let script = format!(".headers on\n.mode list\n.separator \"\\t\"\n{sql};\n");
    let out = reference::run_script(&twins.theirs, &script).unwrap();
    let want: Vec<&str> = out.lines().next().unwrap().split('\t').collect();
    let got = Database::open(&twins.ours)
        .unwrap()
        .query(sql)
        .unwrap()
        .columns;
    assert_eq!(got, want, "{sql}");
}

#[test]
fn one_row() {
    let twins = Twins::new("returning-one", SETUP);
    let sql = "INSERT INTO t VALUES (2, 20, 'y', 2.5) RETURNING id, a, b, c";
    assert_eq!(same_rows(&twins, sql).len(), 1);
    twins.compare(&["t"]);
}

#[test]
fn many_rows_in_order() {
    let twins = Twins::new("returning-many", SETUP);
    let sql = "INSERT INTO t(a, b) VALUES (30, 'p'), (40, 'q'), (50, 'r') RETURNING id, b";
    assert_eq!(same_rows(&twins, sql).len(), 3);
    twins.compare(&["t"]);
}

#[test]
fn insert_select() {
    let twins = Twins::new("returning-select", SETUP);
    let sql = "INSERT INTO t(a, b) SELECT a + 100, b FROM t RETURNING *";
    assert_eq!(same_rows(&twins, sql).len(), 1);
    twins.compare(&["t"]);
}

#[test]
fn default_values() {
    let twins = Twins::new(
        "returning-default",
        "CREATE TABLE d(x INTEGER DEFAULT 7, y TEXT DEFAULT 'z');",
    );
    let sql = "INSERT INTO d DEFAULT VALUES RETURNING *";
    assert_eq!(
        same_rows(&twins, sql),
        vec![vec![Val::Int(7), Val::Text("z".into())]]
    );
    twins.compare(&["d"]);
}

#[test]
fn star_and_aliases_and_expressions() {
    let twins = Twins::new("returning-star", SETUP);
    let sql =
        "INSERT INTO t(a) VALUES (60) RETURNING *, a * 2 AS twice, b || '!', rowid, oid, _rowid_";
    assert_eq!(same_rows(&twins, sql).len(), 1);
    twins.compare(&["t"]);
}

#[test]
fn column_names() {
    for list in ["a", "a + 1", "a AS z", "t.a", "*"] {
        let sql = format!("INSERT INTO t(a) VALUES (70) RETURNING {list}");
        same_names(&Twins::new("returning-names", SETUP), &sql);
    }
}

#[test]
fn affinity_and_default_are_applied() {
    let twins = Twins::new(
        "returning-affinity",
        "CREATE TABLE n(i INTEGER, r REAL, s TEXT DEFAULT 'dflt');",
    );
    let sql = "INSERT INTO n(i, r) VALUES ('5', 3) RETURNING i, r, s, typeof(i), typeof(r)";
    assert_eq!(
        same_rows(&twins, sql),
        vec![vec![
            Val::Int(5),
            Val::Real(3.0),
            Val::Text("dflt".into()),
            Val::Text("integer".into()),
            Val::Text("real".into()),
        ]]
    );
    twins.compare(&["n"]);
}

#[test]
fn or_ignore_skips_the_row() {
    let twins = Twins::new("returning-ignore", SETUP);
    let sql = "INSERT OR IGNORE INTO t(id, a) VALUES (1, 99), (3, 70) RETURNING id";
    assert_eq!(same_rows(&twins, sql), vec![vec![Val::Int(3)]]);
    twins.compare(&["t"]);
}

#[test]
fn or_replace_gives_the_new_row() {
    let twins = Twins::new("returning-replace", SETUP);
    let sql = "INSERT OR REPLACE INTO t VALUES (1, 10, 'n', 0) RETURNING id, a, b";
    assert_eq!(
        same_rows(&twins, sql),
        vec![vec![Val::Int(1), Val::Int(10), Val::Text("n".into())]]
    );
    twins.compare(&["t"]);
}

#[test]
fn a_failing_statement_changes_nothing() {
    let twins = Twins::new("returning-fail", SETUP);
    let sql = "INSERT INTO t(a) VALUES (80), (81), (10) RETURNING a";
    same_error(&twins.ours, sql);
    twins.compare(&["t"]);
}

#[test]
fn returning_errors_match_the_reference() {
    let twins = Twins::new("returning-errors", SETUP);
    for sql in [
        "INSERT INTO t(a) VALUES (90) RETURNING t.*",
        "INSERT INTO t(a) VALUES (90) RETURNING count(*)",
        "INSERT INTO t(a) VALUES (90) RETURNING sum(a)",
        "INSERT INTO t(a) VALUES (90) RETURNING row_number() OVER ()",
        "INSERT INTO t(a) VALUES (90) RETURNING nope",
    ] {
        same_error(&twins.ours, sql);
    }
    twins.compare(&["t"]);
}

#[test]
fn a_subquery_in_returning_is_unsupported() {
    let twins = Twins::new("returning-subquery", SETUP);
    let message = rsqlite_rows(
        &twins.ours,
        "INSERT INTO t(a) VALUES (90) RETURNING (SELECT max(a) FROM t)",
    )
    .unwrap_err();
    assert!(message.starts_with("unsupported"), "{message}");
    let count = reference::query(&twins.ours, "SELECT count(*) FROM t WHERE a = 90").unwrap();
    assert_eq!(count, vec![vec![Val::Int(0)]]);
}

#[test]
fn insert_returning_in_a_transaction() {
    let twins = Twins::new("returning-transaction", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    let result = db
        .query("INSERT INTO t(a) VALUES (91) RETURNING a")
        .unwrap();
    assert_eq!(result.rows, vec![vec![rsqlite::Value::Integer(91)]]);
    db.query("ROLLBACK").unwrap();
    twins.compare(&["t"]);
}

#[test]
fn integrity_check_after_returning() {
    // 100 rows of about 60 bytes, so that the rows of `big` span more than one page.
    let rows: Vec<String> = (0..100)
        .map(|i| format!("('row {i} {}')", "x".repeat(50)))
        .collect();
    let setup = format!(
        "CREATE TABLE src(n TEXT); CREATE TABLE big(id INTEGER PRIMARY KEY, n TEXT); \
        INSERT INTO src VALUES {};",
        rows.join(", ")
    );
    let twins = Twins::new("returning-integrity", &setup);
    let sql = "INSERT INTO big(n) SELECT n FROM src RETURNING id";
    assert_eq!(same_rows(&twins, sql).len(), 100);
    twins.compare(&["big", "src"]);
}

/// `SETUP` and two more rows: `a` is 10, 20 and 30.
const THREE_ROWS: &str =
    "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER UNIQUE, b TEXT DEFAULT 'd', c REAL); \
    INSERT INTO t VALUES (1, 10, 'x', 1.5), (2, 20, 'y', 2.5), (3, 30, 'z', 3.5);";

#[test]
fn update_gives_the_new_values() {
    let twins = Twins::new("returning-update", THREE_ROWS);
    let sql = "UPDATE t SET a = a + 1 RETURNING a, rowid";
    assert_eq!(same_rows(&twins, sql).len(), 3);
    twins.compare(&["t"]);
}

#[test]
fn update_with_the_rowid_alias() {
    let twins = Twins::new("returning-update-alias", THREE_ROWS);
    let sql = "UPDATE t SET id = id + 10 RETURNING id, a";
    assert_eq!(
        same_rows(&twins, sql),
        vec![
            vec![Val::Int(11), Val::Int(10)],
            vec![Val::Int(12), Val::Int(20)],
            vec![Val::Int(13), Val::Int(30)],
        ]
    );
    twins.compare(&["t"]);
}

#[test]
fn update_with_no_matching_row() {
    let twins = Twins::new("returning-update-none", SETUP);
    let sql = "UPDATE t SET a = 0 WHERE id = 999 RETURNING a, b";
    assert!(same_rows(&twins, sql).is_empty());
    let columns = Database::open(&twins.ours)
        .unwrap()
        .query(sql)
        .unwrap()
        .columns;
    assert_eq!(columns, ["a", "b"]);
    twins.compare(&["t"]);
}

#[test]
fn delete_gives_the_old_values() {
    let twins = Twins::new("returning-delete", THREE_ROWS);
    let sql = "DELETE FROM t WHERE id > 1 RETURNING *";
    assert_eq!(same_rows(&twins, sql).len(), 2);
    twins.compare(&["t"]);
}

#[test]
fn delete_without_where() {
    let twins = Twins::new("returning-delete-all", THREE_ROWS);
    let sql = "DELETE FROM t RETURNING id, a";
    assert_eq!(same_rows(&twins, sql).len(), 3);
    twins.compare(&["t"]);
}

#[test]
fn update_failing_on_a_unique_index_changes_nothing() {
    let twins = Twins::new("returning-update-fail", THREE_ROWS);
    // The first row becomes 11, so the third row breaks `UNIQUE (a)`.
    let sql = "UPDATE t SET a = CASE id WHEN 3 THEN 11 ELSE a + 1 END RETURNING a";
    same_error(&twins.ours, sql);
    twins.compare(&["t"]);
    let rows = reference::query(&twins.ours, "SELECT sum(a) FROM t").unwrap();
    assert_eq!(rows, vec![vec![Val::Int(60)]]);
}

#[test]
fn update_or_ignore_gives_no_row_for_a_skipped_row() {
    let twins = Twins::new("returning-update-ignore", THREE_ROWS);
    let sql = "UPDATE OR IGNORE t SET a = 20 RETURNING id";
    assert_eq!(same_rows(&twins, sql).len(), 1);
    twins.compare(&["t"]);
}

#[test]
fn update_and_delete_column_names() {
    for list in ["a", "a + 1", "a AS z", "t.a", "*"] {
        for statement in ["UPDATE t SET b = 'k'", "DELETE FROM t"] {
            let sql = format!("{statement} RETURNING {list}");
            same_names(&Twins::new("returning-change-names", SETUP), &sql);
        }
    }
}

#[test]
fn update_and_delete_returning_errors_match_the_reference() {
    let twins = Twins::new("returning-change-errors", SETUP);
    for statement in ["UPDATE t SET a = 11", "DELETE FROM t"] {
        for list in ["t.*", "count(*)", "sum(a)", "row_number() OVER ()", "nope"] {
            same_error(&twins.ours, &format!("{statement} RETURNING {list}"));
        }
    }
    twins.compare(&["t"]);
}

#[test]
fn a_subquery_in_update_or_delete_returning_is_unsupported() {
    let twins = Twins::new("returning-change-subquery", SETUP);
    for sql in [
        "UPDATE t SET a = 11 RETURNING (SELECT max(a) FROM t)",
        "DELETE FROM t RETURNING (SELECT max(a) FROM t)",
    ] {
        let message = rsqlite_rows(&twins.ours, sql).unwrap_err();
        assert!(message.starts_with("unsupported"), "{sql}: {message}");
    }
    let rows = reference::query(&twins.ours, "SELECT count(*), sum(a) FROM t").unwrap();
    assert_eq!(rows, vec![vec![Val::Int(1), Val::Int(10)]]);
}

#[test]
fn update_and_delete_returning_in_a_transaction() {
    let twins = Twins::new("returning-change-transaction", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    let result = db.query("UPDATE t SET a = 12 RETURNING a").unwrap();
    assert_eq!(result.rows, vec![vec![rsqlite::Value::Integer(12)]]);
    let result = db.query("DELETE FROM t RETURNING a").unwrap();
    assert_eq!(result.rows, vec![vec![rsqlite::Value::Integer(12)]]);
    db.query("ROLLBACK").unwrap();
    twins.compare(&["t"]);
}

#[test]
fn integrity_check_after_update_and_delete_returning() {
    // 100 rows of about 60 bytes, so that the rows of `big` span more than one page.
    let rows: Vec<String> = (0..100)
        .map(|i| format!("('row {i} {}')", "x".repeat(50)))
        .collect();
    let setup = format!(
        "CREATE TABLE src(n TEXT); CREATE TABLE big(id INTEGER PRIMARY KEY, n TEXT); \
        INSERT INTO src VALUES {}; INSERT INTO big(n) SELECT n FROM src;",
        rows.join(", ")
    );
    let twins = Twins::new("returning-change-integrity", &setup);
    let sql = "UPDATE big SET n = n || 'y' RETURNING id";
    assert_eq!(same_rows(&twins, sql).len(), 100);
    let sql = "DELETE FROM big WHERE id % 2 = 0 RETURNING id";
    assert_eq!(same_rows(&twins, sql).len(), 50);
    twins.compare(&["big", "src"]);
}
