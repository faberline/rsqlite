//! Unit tests of `CREATE VIEW`, `DROP VIEW` and the rows of a view.

use super::view::view_rows;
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
    match db.query(sql) {
        Err(Error::Sql(message)) => message,
        other => panic!("{sql}: {other:?}"),
    }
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
        let result = view_rows(&mut pager, &view_entry(sql), &mut Vec::new());
        match result {
            Err(Error::Corrupt(message)) => {
                assert_eq!(message, "the view v has no CREATE VIEW statement");
            }
            other => panic!("{sql:?}: {other:?}"),
        }
    }
}

#[test]
fn a_view_that_names_itself_is_circular_in_the_rows() {
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    let mut stack = vec!["V".to_string()];
    let entry = view_entry(Some("CREATE VIEW v AS SELECT 1"));
    match view_rows(&mut pager, &entry, &mut stack) {
        Err(Error::Sql(message)) => assert_eq!(message, "view v is circularly defined"),
        other => panic!("{other:?}"),
    }
}
