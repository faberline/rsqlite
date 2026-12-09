//! Unit tests of `CREATE TRIGGER` and `DROP TRIGGER`: the schema rows.

use crate::{Database, MemStorage, Value};

fn database(setup: &str) -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(setup).unwrap();
    db
}

fn sql_error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

/// The number of trigger rows of the schema.
fn trigger_rows(db: &mut Database) -> Value {
    db.query("SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'")
        .unwrap()
        .rows[0][0]
        .clone()
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

#[test]
fn create_trigger_writes_one_schema_row() {
    let mut db = database("CREATE TABLE t(a);");
    db.query("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap();
    let rows = db
        .query(
            "SELECT type, name, tbl_name, rootpage, sql FROM sqlite_schema WHERE type = 'trigger'",
        )
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![vec![
            text("trigger"),
            text("g"),
            text("t"),
            Value::Integer(0),
            text("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"),
        ]]
    );
}

#[test]
fn create_trigger_refuses_a_clash_and_a_missing_table() {
    let mut db = database("CREATE TABLE t(a); CREATE VIEW v AS SELECT 1; CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END;");
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"
        ),
        "trigger g already exists"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER x AFTER INSERT ON nope BEGIN SELECT 1; END"
        ),
        "no such table: main.nope"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER x AFTER INSERT ON v BEGIN SELECT 1; END"
        ),
        "cannot create AFTER trigger on view: v"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER x BEFORE INSERT ON v BEGIN SELECT 1; END"
        ),
        "cannot create BEFORE trigger on view: v"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER sqlite_x AFTER INSERT ON t BEGIN SELECT 1; END"
        ),
        "object name reserved for internal use: sqlite_x"
    );
    // `IF NOT EXISTS` accepts a trigger of the same name and writes no row.
    db.query("CREATE TRIGGER IF NOT EXISTS g AFTER INSERT ON t BEGIN SELECT 2; END")
        .unwrap();
    assert_eq!(trigger_rows(&mut db), Value::Integer(1));
}

#[test]
fn a_trigger_on_a_system_table_is_refused() {
    let mut db = database("CREATE TABLE a(id INTEGER PRIMARY KEY AUTOINCREMENT);");
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE TRIGGER g AFTER INSERT ON sqlite_sequence BEGIN SELECT 1; END"
        ),
        "cannot create trigger on system table"
    );
}

#[test]
fn a_table_of_the_same_name_is_not_a_clash() {
    let mut db = database("CREATE TABLE t(a); CREATE TABLE log(x);");
    db.query("CREATE TRIGGER t AFTER INSERT ON t BEGIN SELECT 1; END; CREATE TRIGGER log AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap();
    assert_eq!(trigger_rows(&mut db), Value::Integer(2));
}

#[test]
fn a_table_with_a_trigger_stays_read_only() {
    let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    db.query("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap();
    assert!(sql_error(&mut db, "INSERT INTO t VALUES (2)").starts_with("unsupported"));
    assert_eq!(
        db.query("SELECT count(*) FROM t").unwrap().rows[0][0],
        Value::Integer(1)
    );
}

#[test]
fn drop_trigger_removes_the_row_and_its_absence_is_handled() {
    let mut db =
        database("CREATE TABLE t(a); CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END;");
    db.query("DROP TRIGGER g").unwrap();
    assert_eq!(trigger_rows(&mut db), Value::Integer(0));
    assert_eq!(sql_error(&mut db, "DROP TRIGGER g"), "no such trigger: g");
    db.query("DROP TRIGGER IF EXISTS g").unwrap();
}

#[test]
fn drop_table_removes_its_triggers() {
    let mut db =
        database("CREATE TABLE t(a); CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END;");
    db.query("DROP TABLE t").unwrap();
    assert_eq!(trigger_rows(&mut db), Value::Integer(0));
}
