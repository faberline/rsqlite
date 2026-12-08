//! Unit tests of `CREATE VIEW`, `DROP VIEW` and the rows of a view.

use super::view::view_rows;
use super::with::Context;
use crate::error::Error;
use crate::schema::{ObjectKind, SchemaEntry};
use crate::storage::Pager;
use crate::{Database, MemStorage};

fn database(setup: &str) -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(setup).unwrap();
    db
}

fn sql_error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

fn view_entry(sql: Option<&str>) -> SchemaEntry {
    SchemaEntry {
        rowid: 1,
        kind: ObjectKind::View,
        name: "v".into(),
        table_name: "v".into(),
        root_page: 0,
        sql: sql.map(str::to_string),
    }
}

#[test]
fn create_view_refuses_a_reserved_name_and_a_clash() {
    let mut db = database("CREATE TABLE t(a); CREATE INDEX ix ON t(a); CREATE VIEW v AS SELECT 1;");
    assert_eq!(
        sql_error(&mut db, "CREATE VIEW sqlite_x AS SELECT 1"),
        "object name reserved for internal use: sqlite_x"
    );
    assert_eq!(
        sql_error(&mut db, "CREATE VIEW t AS SELECT 1"),
        "table t already exists"
    );
    assert_eq!(
        sql_error(&mut db, "CREATE VIEW IF NOT EXISTS ix AS SELECT 1"),
        "there is already an index named ix"
    );
    // `IF NOT EXISTS` accepts a table and a view of the same name.
    db.query("CREATE VIEW IF NOT EXISTS t AS SELECT 1; CREATE VIEW IF NOT EXISTS v AS SELECT 2")
        .unwrap();
}

#[test]
fn drop_view_of_a_table_is_refused() {
    let mut db = database("CREATE TABLE t(a);");
    assert_eq!(
        sql_error(&mut db, "DROP VIEW t"),
        "use DROP TABLE to delete table t"
    );
}

#[test]
fn a_view_reads_a_missing_table_by_its_schema_name() {
    let mut db = database(
        "CREATE TABLE t(a); CREATE VIEW m AS SELECT * FROM nosuch; CREATE VIEW f AS SELECT zz FROM t;",
    );
    assert_eq!(
        sql_error(&mut db, "SELECT * FROM m"),
        "no such table: main.nosuch"
    );
    // Another error of the query keeps its own message.
    assert!(sql_error(&mut db, "SELECT * FROM f").contains("zz"));
}

#[test]
fn a_view_row_without_a_create_view_statement_is_corrupt() {
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    for sql in [None, Some("CREATE TABLE v(a)")] {
        let error = view_rows(&mut pager, &view_entry(sql), &mut Context::default()).unwrap_err();
        assert!(
            matches!(error, Error::Corrupt(ref m) if m == "the view v has no CREATE VIEW statement")
        );
    }
}

#[test]
fn a_view_that_names_itself_is_circular_in_the_rows() {
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    let mut cx = Context::default();
    cx.views.push("V".to_string());
    let entry = view_entry(Some("CREATE VIEW v AS SELECT 1"));
    let error = view_rows(&mut pager, &entry, &mut cx).unwrap_err();
    assert_eq!(error.to_string(), "view v is circularly defined");
}

#[test]
fn drop_view_removes_the_row_and_its_absence_is_handled() {
    let mut db = database("CREATE TABLE t(a); CREATE VIEW v AS SELECT a FROM t;");
    db.query("DROP VIEW v").unwrap();
    db.query("DROP VIEW IF EXISTS v").unwrap();
    assert_eq!(sql_error(&mut db, "DROP VIEW v"), "no such view: v");
}

#[test]
fn a_view_with_a_column_list_names_and_reads_its_rows() {
    let mut db = database("CREATE TABLE t(a, b); INSERT INTO t VALUES (1, 'x'), (2, 'y');");
    db.query("CREATE VIEW k(first, second) AS SELECT a, b FROM t")
        .unwrap();
    let result = db
        .query("SELECT second, first FROM k ORDER BY first")
        .unwrap();
    assert_eq!(result.columns, ["second", "first"]);
    assert_eq!(result.rows.len(), 2);
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE VIEW bad(a) AS SELECT a, b FROM t; SELECT * FROM bad"
        ),
        "expected 1 columns for 'bad' but got 2"
    );
}

#[test]
fn a_view_without_a_column_list_takes_the_names_of_its_select() {
    let mut db = database("CREATE TABLE t(a); CREATE VIEW v AS SELECT a AS x FROM t;");
    assert_eq!(
        sql_error(&mut db, "CREATE VIEW v AS SELECT 1"),
        "view v already exists"
    );
    assert_eq!(db.query("SELECT x FROM v").unwrap().columns, ["x"]);
}
