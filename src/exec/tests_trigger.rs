//! Unit tests of `CREATE TRIGGER` and `DROP TRIGGER`: the schema rows.

use crate::value::Value;
use crate::{Database, MemStorage};

fn database(setup: &str) -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(setup).unwrap();
    db
}

fn sql_error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

fn text(text: &str) -> Value {
    Value::Text(text.to_string())
}

#[test]
fn create_trigger_writes_one_schema_row() {
    let mut db = database("CREATE TABLE t(a);");
    db.query("CREATE TRIGGER g AFTER INSERT ON T BEGIN SELECT 1; END")
        .unwrap();
    let result = db
        .query(
            "SELECT type, name, tbl_name, rootpage, sql FROM sqlite_schema WHERE type = 'trigger'",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![
            text("trigger"),
            text("g"),
            text("T"),
            Value::Integer(0),
            text("CREATE TRIGGER g AFTER INSERT ON T BEGIN SELECT 1; END"),
        ]]
    );
}

#[test]
fn create_trigger_refuses_a_clash_and_a_missing_table() {
    let mut db = database(
        "CREATE TABLE t(a); CREATE VIEW v AS SELECT a FROM t; \
         CREATE TABLE k(id INTEGER PRIMARY KEY AUTOINCREMENT);",
    );
    db.query("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap();
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"
        ),
        "trigger g already exists"
    );
    db.query("CREATE TRIGGER IF NOT EXISTS g AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap();
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)]]);
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER h AFTER INSERT ON nope BEGIN SELECT 1; END"
        ),
        "no such table: main.nope"
    );
    // The table is looked up first, so a clash or a reserved name does not win.
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER g AFTER INSERT ON nope BEGIN SELECT 1; END"
        ),
        "no such table: main.nope"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER IF NOT EXISTS g AFTER INSERT ON nope BEGIN SELECT 1; END"
        ),
        "no such table: main.nope"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER sqlite_x AFTER INSERT ON nope BEGIN SELECT 1; END"
        ),
        "no such table: main.nope"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER g AFTER INSERT ON v BEGIN SELECT 1; END"
        ),
        "trigger g already exists"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER sqlite_x AFTER INSERT ON sqlite_schema BEGIN SELECT 1; END"
        ),
        "object name reserved for internal use: sqlite_x"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER h BEFORE INSERT ON v BEGIN SELECT 1; END"
        ),
        "cannot create BEFORE trigger on view: v"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER h AFTER INSERT ON v BEGIN SELECT 1; END"
        ),
        "cannot create AFTER trigger on view: v"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER sqlite_x AFTER INSERT ON t BEGIN SELECT 1; END"
        ),
        "object name reserved for internal use: sqlite_x"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER h AFTER INSERT ON sqlite_sequence BEGIN SELECT 1; END"
        ),
        "cannot create trigger on system table"
    );
    // A missing name that starts with `sqlite_` is not a system table.
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER h AFTER INSERT ON sqlite_nope BEGIN SELECT 1; END"
        ),
        "no such table: main.sqlite_nope"
    );
    for name in [
        "sqlite_master",
        "SQLITE_SCHEMA",
        "sqlite_temp_master",
        "sqlite_temp_schema",
    ] {
        let sql = format!("CREATE TRIGGER h AFTER INSERT ON {name} BEGIN SELECT 1; END");
        assert_eq!(
            sql_error(&mut db, &sql),
            "cannot create trigger on system table",
            "{name}"
        );
    }
}

#[test]
fn create_trigger_on_a_temp_table_is_unsupported() {
    let mut db = database("CREATE TABLE t(a); CREATE TEMP TABLE tt(a);");
    let error = db
        .query("CREATE TRIGGER g AFTER INSERT ON tt BEGIN SELECT 1; END")
        .unwrap_err();
    assert_eq!(
        error,
        crate::Error::Unsupported("a trigger on a temp table".into())
    );
}

#[test]
fn a_table_or_a_view_can_share_the_name_of_a_trigger() {
    let mut db = database("CREATE TABLE t(a); CREATE VIEW v AS SELECT a FROM t;");
    db.query("CREATE TRIGGER t AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap();
    db.query("CREATE TRIGGER v AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap();
}

#[test]
fn drop_trigger_removes_the_row_and_its_absence_is_handled() {
    let mut db =
        database("CREATE TABLE t(a); CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END;");
    db.query("DROP TRIGGER g").unwrap();
    db.query("DROP TRIGGER IF EXISTS g").unwrap();
    assert_eq!(sql_error(&mut db, "DROP TRIGGER g"), "no such trigger: g");
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
}
