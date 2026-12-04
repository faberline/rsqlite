//! The temp database, compared with the reference program.

use crate::differential::rsqlite_rows;
use crate::reference::{self, TempDir, Val};
use crate::write::check;

const SETUP: &str =
    "CREATE TABLE m(a INTEGER PRIMARY KEY, b); INSERT INTO m VALUES (1,'main1'),(2,'main2');";

/// The two programs run `script` on two copies of one file. The rows of its last `SELECT` must be
/// equal, and the reference program must find no fault in the file of rsqlite.
fn same_script(script: &str) {
    let dir = TempDir::new("temp-table");
    let (ours, theirs) = (dir.file("ours.db"), dir.file("theirs.db"));
    reference::exec(&ours, SETUP).unwrap();
    reference::exec(&theirs, SETUP).unwrap();
    let want = reference::query(&theirs, script).unwrap();
    let got = rsqlite_rows(&ours, script).unwrap();
    assert_eq!(got, want, "{script}");
    check(&ours);
}

/// Both programs refuse `script`, and the reference message contains ours.
fn same_script_error(script: &str) {
    let dir = TempDir::new("temp-table-error");
    let (ours, theirs) = (dir.file("ours.db"), dir.file("theirs.db"));
    reference::exec(&ours, SETUP).unwrap();
    reference::exec(&theirs, SETUP).unwrap();
    let want = reference::query(&theirs, script).unwrap_err();
    let got = rsqlite_rows(&ours, script).unwrap_err();
    assert!(
        want.contains(&got),
        "{script}: rsqlite `{got}`, reference `{want}`"
    );
    check(&ours);
}

/// rsqlite refuses `script` with a message that contains `text`. The reference program accepts it.
fn we_say_unsupported(script: &str, text: &str) {
    let dir = TempDir::new("temp-table-refused");
    let db = dir.file("a.db");
    reference::exec(&db, SETUP).unwrap();
    reference::query(&db, script).unwrap();
    let error = rsqlite_rows(&db, script).unwrap_err();
    assert!(error.contains(text), "{script}: {error}");
    check(&db);
}

#[test]
fn create_temp_table_and_read_it_back() {
    same_script(
        "CREATE TEMP TABLE t(a, b); INSERT INTO t VALUES (1,'x'),(2,'y'); SELECT a, b FROM t ORDER BY a;",
    );
    same_script(
        "CREATE TEMPORARY TABLE t(a, b); INSERT INTO t VALUES (1,'x'),(2,'y'); SELECT a, b FROM t ORDER BY a;",
    );
    same_script(
        "CREATE TEMP TABLE t(a, b); INSERT INTO temp.t VALUES (1,'x'),(2,'y'); SELECT a, b FROM temp.t ORDER BY a;",
    );
    same_script("CREATE TABLE temp.t(a, b); INSERT INTO t VALUES (1,'x'),(2,'y'); SELECT a, b FROM t ORDER BY a;");
}

#[test]
fn temp_t_in_each_single_table_statement() {
    let start = "CREATE TEMP TABLE t(a, b); INSERT INTO temp.t VALUES (1,'x'),(2,'y');";
    same_script(&format!(
        "{start} UPDATE temp.t SET b = 'z' WHERE a = 1; SELECT * FROM t ORDER BY a;"
    ));
    same_script(&format!(
        "{start} DELETE FROM temp.t WHERE a = 2; SELECT * FROM t;"
    ));
    same_script(&format!(
        "{start} CREATE INDEX ti ON t(a); SELECT b FROM t WHERE a = 1;"
    ));
    same_script(&format!(
        "{start} ALTER TABLE temp.t RENAME TO u; SELECT * FROM u ORDER BY a;"
    ));
    same_script(&format!(
        "{start} DROP TABLE temp.t; SELECT count(*) FROM m;"
    ));
}

#[test]
fn a_temp_table_hides_a_main_table() {
    same_script("CREATE TEMP TABLE m(a, b); INSERT INTO m VALUES (9,'temp'); SELECT * FROM m;");
    same_script(
        "CREATE TEMP TABLE m(a, b); INSERT INTO m VALUES (9,'temp'); SELECT * FROM main.m ORDER BY a;",
    );
    same_script(
        "CREATE TEMP TABLE m(a, b); INSERT INTO m VALUES (9,'temp'); DROP TABLE m; SELECT * FROM m ORDER BY a;",
    );
}

#[test]
fn a_view_and_an_index_with_temp_tables() {
    same_script(
        "CREATE TEMP TABLE m(a, b); INSERT INTO m VALUES (9,'temp'); CREATE VIEW v AS SELECT a FROM main.m; SELECT a FROM v ORDER BY a;",
    );
    same_script(
        "CREATE TEMP TABLE t(a); CREATE INDEX i ON m(b); CREATE INDEX i ON t(a); SELECT name FROM sqlite_schema ORDER BY name;",
    );
    same_script(
        "CREATE TEMP TABLE t(a); CREATE INDEX i ON m(b); CREATE INDEX i ON t(a); DROP INDEX i; CREATE INDEX i ON t(a); SELECT name FROM sqlite_schema ORDER BY name;",
    );
}

#[test]
fn a_temp_table_in_a_subquery_and_a_compound() {
    same_script("CREATE TEMP TABLE t(a); INSERT INTO t VALUES (5); SELECT (SELECT max(a) FROM t);");
    same_script(
        "CREATE TEMP TABLE t(a); INSERT INTO t VALUES (5); SELECT a FROM t UNION ALL SELECT a FROM temp.t ORDER BY a;",
    );
    same_script(
        "CREATE TEMP TABLE t(a); INSERT INTO t VALUES (5), (6); CREATE TEMP TABLE u(a); INSERT INTO u SELECT a FROM t WHERE a IN (SELECT a FROM t WHERE a > 5); SELECT a FROM u;",
    );
}

#[test]
fn an_error_matches_the_reference() {
    same_script_error("CREATE TEMP TABLE main.t(a)");
    same_script_error("CREATE TEMP TABLE t(a); CREATE VIEW v AS SELECT a FROM temp.t");
    same_script_error("CREATE VIEW w AS SELECT 1; CREATE TEMP TABLE w(a); DROP VIEW w");
    same_script_error("CREATE TABLE nosuch.t(a)");
    same_script_error("SELECT * FROM nosuch.t");
}

#[test]
fn the_file_has_no_trace_of_the_temp_table() {
    let dir = TempDir::new("temp-table-trace");
    let db = dir.file("a.db");
    reference::exec(&db, SETUP).unwrap();
    rsqlite::Database::open(&db)
        .unwrap()
        .query("CREATE TEMP TABLE t(a); INSERT INTO t VALUES (1);")
        .unwrap();
    check(&db);
    let tables = reference::query(&db, "SELECT name FROM sqlite_schema ORDER BY name").unwrap();
    assert_eq!(tables, [[Val::Text("m".into())]]);
}

#[test]
fn a_statement_over_both_databases_is_unsupported() {
    let mixed = "a statement over the main and the temp database";
    we_say_unsupported("CREATE TEMP TABLE n(a); SELECT * FROM m, n;", mixed);
    we_say_unsupported(
        "CREATE TEMP TABLE n(a); SELECT a FROM n UNION SELECT a FROM m;",
        mixed,
    );
    we_say_unsupported(
        "CREATE TEMP TABLE n(a); INSERT INTO m(a) SELECT a FROM n;",
        mixed,
    );
    we_say_unsupported(
        "CREATE TEMP TABLE n(a); UPDATE m SET b = (SELECT max(a) FROM n);",
        mixed,
    );
    we_say_unsupported(
        "CREATE TEMP TABLE n(a); DELETE FROM m WHERE EXISTS (SELECT 1 FROM n);",
        mixed,
    );
    we_say_unsupported(
        "CREATE TEMP TABLE n(a); SELECT a FROM m WHERE EXISTS (SELECT 1 FROM n);",
        mixed,
    );
    we_say_unsupported(
        "CREATE TEMP TABLE n(a); SELECT a FROM m WHERE a IN (SELECT a FROM n);",
        mixed,
    );
}

/// The two programs run `script` on two copies of one file, and the files must hold the same
/// rows of `m` afterwards. The reference program must find no fault in the file of rsqlite.
fn same_file_after(script: &str) {
    let dir = TempDir::new("temp-table-file");
    let (ours, theirs) = (dir.file("ours.db"), dir.file("theirs.db"));
    reference::exec(&ours, SETUP).unwrap();
    reference::exec(&theirs, SETUP).unwrap();
    reference::exec(&theirs, script).unwrap();
    let mut database = rsqlite::Database::open(&ours).unwrap();
    database.query(script).unwrap();
    drop(database);
    let read = "SELECT a, b FROM m ORDER BY a";
    assert_eq!(
        reference::query(&ours, read).unwrap(),
        reference::query(&theirs, read).unwrap(),
        "{script}"
    );
    check(&ours);
}

#[test]
fn begin_rollback_covers_both_databases() {
    let prefix = "CREATE TEMP TABLE t(a); INSERT INTO t VALUES (10); BEGIN; INSERT INTO m VALUES (3,'main3'); INSERT INTO t VALUES (20); UPDATE t SET a = 11 WHERE a = 10;";
    same_script(&format!(
        "{prefix} ROLLBACK; SELECT a, b FROM m ORDER BY a;"
    ));
    same_script(&format!("{prefix} ROLLBACK; SELECT a FROM t ORDER BY a;"));
    same_script(&format!("{prefix} COMMIT; SELECT a, b FROM m ORDER BY a;"));
    same_script(&format!("{prefix} COMMIT; SELECT a FROM t ORDER BY a;"));
}

#[test]
fn begin_with_a_temp_table_made_inside() {
    same_script_error(
        "BEGIN; CREATE TEMP TABLE t(a); INSERT INTO t VALUES (1); ROLLBACK; SELECT a FROM t;",
    );
    same_script(
        "BEGIN; CREATE TEMP TABLE t(a); INSERT INTO t VALUES (1); COMMIT; SELECT a FROM t;",
    );
}

#[test]
fn a_temp_only_transaction() {
    same_script(
        "CREATE TEMP TABLE t(a); BEGIN; INSERT INTO t VALUES (1), (2); DELETE FROM t WHERE a = 1; COMMIT; SELECT a FROM t ORDER BY a;",
    );
    same_script(
        "CREATE TEMP TABLE t(a); INSERT INTO t VALUES (7); BEGIN; DELETE FROM t; ROLLBACK; SELECT a FROM t;",
    );
}

#[test]
fn the_file_after_begin_over_both_databases() {
    same_file_after(
        "CREATE TEMP TABLE t(a); BEGIN; INSERT INTO m VALUES (3,'x'); INSERT INTO t VALUES (1); ROLLBACK;",
    );
    same_file_after(
        "CREATE TEMP TABLE t(a); BEGIN; INSERT INTO m VALUES (3,'x'); INSERT INTO t VALUES (1); COMMIT;",
    );
    same_file_after("BEGIN; CREATE TEMP TABLE t(a); UPDATE m SET b = 'y' WHERE a = 1; COMMIT;");
}
