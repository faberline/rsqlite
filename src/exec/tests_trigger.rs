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

#[test]
fn an_after_insert_trigger_writes_new() {
    let mut db = database(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a); CREATE TABLE log(x, y); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.id, NEW.A * 2); END;",
    );
    db.query("INSERT INTO t(a) VALUES (5), (6)").unwrap();
    let rows = db
        .query("SELECT x, y FROM log ORDER BY rowid")
        .unwrap()
        .rows;
    let int = Value::Integer;
    assert_eq!(rows, vec![vec![int(1), int(10)], vec![int(2), int(12)]]);
}

#[test]
fn old_in_an_insert_trigger_fails_before_any_change() {
    let mut db = database(
        "CREATE TABLE t(a); CREATE TABLE log(x); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (old.a); END;",
    );
    assert_eq!(
        sql_error(&mut db, "INSERT INTO t VALUES (1)"),
        "no such column: old.a"
    );
    let rows = db.query("SELECT count(*) FROM t").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
    db.query("CREATE TRIGGER h AFTER DELETE ON t BEGIN INSERT INTO log VALUES (OLD.zz); END")
        .unwrap();
    assert_eq!(
        sql_error(&mut db, "DELETE FROM t WHERE 0"),
        "no such column: OLD.zz"
    );
}

#[test]
fn a_trigger_does_not_fire_itself() {
    let mut db = database(
        "CREATE TABLE t(a); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO t VALUES (new.a + 1); END;",
    );
    db.query("INSERT INTO t VALUES (1)").unwrap();
    let rows = db.query("SELECT a FROM t ORDER BY rowid").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)], vec![Value::Integer(2)]]);
}

#[test]
fn a_before_trigger_fires_before_the_row_is_written() {
    let mut db = database(
        "CREATE TABLE t(a); CREATE TABLE log(x); \
         CREATE TRIGGER g BEFORE INSERT ON t BEGIN INSERT INTO log SELECT count(*) FROM t; END;",
    );
    db.query("INSERT INTO t VALUES (1)").unwrap();
    db.query("INSERT INTO t VALUES (2)").unwrap();
    let rows = db.query("SELECT x FROM log ORDER BY rowid").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)], vec![Value::Integer(1)]]);
    let rows = db.query("SELECT a FROM t ORDER BY rowid").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)], vec![Value::Integer(2)]]);
}

#[test]
fn a_from_table_named_new_wins() {
    let mut db = database(
        "CREATE TABLE new(a); CREATE TABLE t(a); CREATE TABLE log(x); INSERT INTO new VALUES (99); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log SELECT new.a FROM new; END;",
    );
    db.query("INSERT INTO t VALUES (3)").unwrap();
    let rows = db.query("SELECT x FROM log").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(99)]]);
}

/// The schema row of the table `t(a)` and of a trigger on it with `sql`.
fn entries(trigger_sql: Option<&str>) -> Vec<crate::schema::SchemaEntry> {
    use crate::schema::{ObjectKind, SchemaEntry};
    let table = SchemaEntry {
        rowid: 1,
        kind: ObjectKind::Table,
        name: "t".to_string(),
        table_name: "t".to_string(),
        root_page: 2,
        sql: Some("CREATE TABLE t(a)".to_string()),
    };
    let trigger = SchemaEntry {
        rowid: 2,
        kind: ObjectKind::Trigger,
        name: "g".to_string(),
        table_name: "t".to_string(),
        root_page: 0,
        sql: trigger_sql.map(str::to_string),
    };
    vec![table, trigger]
}

#[test]
fn a_trigger_that_rsqlite_cannot_read_does_not_fire() {
    use super::trigger::{row_triggers, Change};
    use crate::sql::TriggerTime::{After, Before};
    for sql in [
        None,
        Some("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT CURRENT_TIMESTAMP; END"),
    ] {
        let found = row_triggers(&entries(sql), "t", After, Change::Insert, &[], &[]).unwrap();
        assert!(found.is_empty(), "{sql:?}");
    }
    let sql = Some("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END");
    let found = row_triggers(&entries(sql), "T", After, Change::Insert, &[], &[]).unwrap();
    assert_eq!(found.len(), 1);
    let found = row_triggers(&entries(sql), "t", Before, Change::Insert, &[], &[]).unwrap();
    assert!(found.is_empty());
    let running = ["G".to_string()];
    let found = row_triggers(&entries(sql), "t", After, Change::Insert, &[], &running);
    assert!(found.unwrap().is_empty());
    let sql = Some("CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT 1; END");
    let found = row_triggers(&entries(sql), "t", Before, Change::Insert, &[], &[]).unwrap();
    assert_eq!(found.len(), 1);
    let found = row_triggers(&entries(sql), "t", After, Change::Insert, &[], &[]).unwrap();
    assert!(found.is_empty());
}

#[test]
fn a_body_statement_that_the_parser_never_gives_is_unsupported() {
    use super::pseudo::Pseudo;
    use super::table::Table;
    use super::trigger::{fire_triggers, RowTrigger};
    use crate::sql::Statement;
    use crate::storage::{MemStorage, Pager};
    let table = Table::find(&entries(None)[..1], "t").unwrap();
    let pseudo = Pseudo {
        table: &table,
        new: None,
        old: None,
    };
    assert_eq!(
        pseudo.statement(&Statement::Begin).unwrap(),
        Statement::Begin
    );
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    let trigger = RowTrigger {
        name: "g".to_string(),
        when: None,
        body: vec![Statement::Begin],
    };
    let error = fire_triggers(&mut pager, &table, &[trigger], None, None, None, &[]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "unsupported: this statement in a trigger body"
    );
}
