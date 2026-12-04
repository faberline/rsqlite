//! The temp schema tables `sqlite_temp_schema` and `sqlite_temp_master`, compared with the
//! reference program.

use crate::differential::rsqlite_rows;
use crate::reference::{self, TempDir};
use crate::write::check;

const SETUP: &str =
    "CREATE TABLE m(a INTEGER PRIMARY KEY, b); INSERT INTO m VALUES (1,'main1'),(2,'main2');";

/// The two programs run `script` on two copies of one file. The rows of its last `SELECT` must be
/// equal, and the reference program must find no fault in the file of rsqlite.
fn same_script(script: &str) {
    let dir = TempDir::new("temp-schema");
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
    let dir = TempDir::new("temp-schema-error");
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

#[test]
fn temp_schema_lists_temp_objects() {
    for name in [
        "sqlite_temp_schema",
        "sqlite_temp_master",
        "temp.sqlite_schema",
        "temp.sqlite_master",
    ] {
        same_script(&format!(
            "CREATE TEMP TABLE t(a, b); CREATE INDEX ti ON t(a); SELECT type, name, tbl_name, rootpage, sql FROM {name} ORDER BY name;"
        ));
    }
}

#[test]
fn schema_table_of_main_ignores_temp() {
    same_script("CREATE TEMP TABLE t(a); SELECT name FROM sqlite_schema ORDER BY name;");
    same_script("CREATE TEMP TABLE t(a); SELECT name FROM main.sqlite_master ORDER BY name;");
}

#[test]
fn temp_schema_is_empty_without_a_temp_table() {
    same_script("SELECT count(*) FROM sqlite_temp_schema;");
}

#[test]
fn temp_schema_after_drop_and_rename() {
    same_script(
        "CREATE TEMP TABLE t(a); CREATE INDEX ti ON t(a); ALTER TABLE t RENAME TO u; SELECT name, tbl_name, sql FROM sqlite_temp_schema ORDER BY name;",
    );
    same_script("CREATE TEMP TABLE t(a); DROP TABLE t; SELECT count(*) FROM sqlite_temp_schema;");
}

#[test]
fn temp_schema_error() {
    same_script_error("SELECT * FROM main.sqlite_temp_schema");
}
