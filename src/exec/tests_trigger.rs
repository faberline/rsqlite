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

/// The values of the column `a` of `t`, in rowid order, as text.
fn column_a(db: &mut Database) -> String {
    let result = db.query("SELECT group_concat(a) FROM t").unwrap();
    match &result.rows[0][0] {
        Value::Text(text) => text.clone(),
        _ => String::new(),
    }
}

#[test]
fn each_raise_action_runs_in_the_library() {
    // The values that sqlite3 3.54.1 gives for the same statements.
    let cases = [
        ("SELECT RAISE(IGNORE) WHERE new.a = 2", "1,3", None),
        ("SELECT RAISE(ABORT, NULL) WHERE new.a = 2", "", Some("")),
        (
            "SELECT RAISE(FAIL, x'4142') WHERE new.a = 2",
            "1",
            Some("AB"),
        ),
        (
            "SELECT RAISE(ROLLBACK, 'x' || new.a) WHERE new.a = 2",
            "",
            Some("x2"),
        ),
        (
            "SELECT RAISE(ABORT, 'n' || count(*)) FROM t",
            "",
            Some("n0"),
        ),
        (
            "SELECT RAISE(ABORT, 'n' || count(*)) FROM t GROUP BY 1",
            "",
            Some("aggregate functions are not allowed in the GROUP BY clause"),
        ),
    ];
    for (body, rows, error) in cases {
        let mut db = database(&format!(
            "CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN {body}; END;"
        ));
        let outcome = db.query("INSERT INTO t VALUES (1), (2), (3)");
        assert_eq!(
            outcome.err().map(|e| e.to_string()),
            error.map(String::from),
            "{body}"
        );
        assert_eq!(column_a(&mut db), rows, "{body}");
    }
}

#[test]
fn raise_runs_only_where_sqlite_runs_it() {
    // Each body skips the row 2 with `RAISE(IGNORE)` and only that row, as
    // in sqlite3 3.54.1.
    for (when, body) in [
        ("", "SELECT 1 WHERE new.a = 2 AND RAISE(IGNORE)"),
        ("", "SELECT 1 WHERE new.a <> 2 OR RAISE(IGNORE)"),
        ("", "SELECT 1 WHERE NOT (new.a <> 2 OR RAISE(IGNORE))"),
        (
            "",
            "SELECT CASE WHEN new.a = 2 AND RAISE(IGNORE) THEN 1 END",
        ),
        ("", "SELECT iif(new.a = 2, RAISE(IGNORE), 0)"),
        ("", "SELECT coalesce(NULLIF(new.a, 2), RAISE(IGNORE))"),
        ("", "SELECT ifnull(NULLIF(new.a, 2), RAISE(IGNORE))"),
        ("", "SELECT (SELECT RAISE(IGNORE)) WHERE new.a = 2"),
        (
            "",
            "SELECT 1 FROM t WHERE t.a = 7 AND new.a = 2 AND RAISE(IGNORE)",
        ),
        (
            "",
            "SELECT 1 WHERE EXISTS (SELECT RAISE(IGNORE)) AND new.a = 2 AND RAISE(IGNORE)",
        ),
        ("WHEN new.a = 2 AND RAISE(IGNORE)", "SELECT 1"),
    ] {
        let mut db = database(&format!(
            "CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t {when} BEGIN {body}; END;"
        ));
        db.query("INSERT INTO t VALUES (1), (2), (3)").unwrap();
        assert_eq!(column_a(&mut db), "1,3", "{when} {body}");
    }
}

#[test]
fn conditions_stop_as_in_sqlite() {
    // `abs` of the least integer is an error: it shows which operands run.
    let error = "abs(-9223372036854775808)";
    let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (3);");
    let count =
        |db: &mut Database, sql: &str| db.query(sql).map(|result| result.rows[0][0].clone());
    for (sql, want) in [
        (format!("SELECT count(*) WHERE 0 AND {error}"), 0),
        (format!("SELECT count(*) WHERE 1 OR {error}"), 1),
        (format!("SELECT count(*) WHERE NOT (1 OR {error})"), 0),
        (format!("SELECT count(*) WHERE NOT (0 AND {error})"), 1),
        (format!("SELECT count(*) WHERE NULL AND {error}"), 0),
        (
            format!("SELECT CASE WHEN 0 AND {error} THEN 1 ELSE 2 END"),
            2,
        ),
        (format!("SELECT coalesce(NULL, 1, {error})"), 1),
        (format!("SELECT ifnull(1, {error})"), 1),
        (format!("SELECT iif(1, 2, {error})"), 2),
        (format!("SELECT iif(0, {error}, 3)"), 3),
        ("SELECT coalesce(NULL, NULL) IS NULL".to_string(), 1),
        ("SELECT iif(0, 1, NULL, 2) IS NULL".to_string(), 1),
        (
            "SELECT count(*) FROM t WHERE a > 1 AND a < 3".to_string(),
            1,
        ),
        ("SELECT count(*) FROM t WHERE a > 1 AND 0".to_string(), 0),
    ] {
        assert_eq!(count(&mut db, &sql), Ok(Value::Integer(want)), "{sql}");
    }
    // A term that reads no column runs once before the rows, also when
    // no row is read, as in SQLite.
    for sql in [
        format!("SELECT count(*) WHERE NOT (NULL AND {error})"),
        format!("SELECT count(*) FROM t WHERE a = 9 AND {error}"),
        format!("SELECT count(*) FROM t AS x JOIN t AS y ON {error}"),
        format!("DELETE FROM t WHERE a = 9 AND {error}"),
    ] {
        let got = db.query(&sql).unwrap_err().to_string();
        assert_eq!(got, "integer overflow", "{sql}");
    }
    db.query(&format!("DELETE FROM t WHERE 0 AND {error}"))
        .unwrap();
    assert_eq!(column_a(&mut db), "1,2,3");
}

#[test]
fn an_order_by_that_nobody_reads_does_not_run() {
    // As in SQLite, the `ORDER BY` of a body `SELECT` and of the `SELECT`
    // of `EXISTS` never runs; a body drops it before it is resolved.
    let skip = "CASE WHEN new.a = 2 THEN RAISE(IGNORE) END";
    for body in [
        format!("SELECT a FROM t ORDER BY {skip};"),
        format!("SELECT a FROM t ORDER BY {skip} LIMIT 1;"),
        "SELECT 1 ORDER BY RAISE(IGNORE);".to_string(),
        "SELECT a FROM t ORDER BY abs(-9223372036854775808), nosuch, 9;".to_string(),
        "SELECT a FROM t UNION ALL SELECT 3 ORDER BY RAISE(IGNORE);".to_string(),
        format!("SELECT 1 WHERE EXISTS (SELECT a FROM t ORDER BY {skip});"),
        format!(
            "SELECT 1 WHERE EXISTS (SELECT a, RAISE(IGNORE) AS r FROM t ORDER BY r, 2, {skip});"
        ),
        "SELECT 1 WHERE EXISTS (SELECT count(*) FROM t ORDER BY RAISE(IGNORE));".to_string(),
    ] {
        let mut db = database(&format!(
            "CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN {body} END;"
        ));
        db.query("INSERT INTO t VALUES (1), (2), (3)").unwrap();
        assert_eq!(column_a(&mut db), "1,2,3", "{body}");
    }
    // The terms of `EXISTS` are still resolved.
    for (term, message) in [
        ("nosuch", "no such column: nosuch"),
        (
            "2",
            "1st ORDER BY term out of range - should be between 1 and 1",
        ),
    ] {
        let mut db = database(&format!(
            "CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN \
             SELECT 1 WHERE EXISTS (SELECT a FROM t ORDER BY {term}); END;"
        ));
        assert_eq!(sql_error(&mut db, "INSERT INTO t VALUES (1)"), message);
    }
}

#[test]
fn a_chain_of_triggers_has_a_limit() {
    use super::depth::MAX_TRIGGER_LEVELS;
    let thread = std::thread::Builder::new().stack_size(8 << 20);
    thread
        .spawn(|| {
            let mut db = database("CREATE TABLE sink(a);");
            for i in 0..MAX_TRIGGER_LEVELS + 2 {
                db.query(&format!("CREATE TABLE t{i}(a)")).unwrap();
            }
            for i in 0..MAX_TRIGGER_LEVELS + 1 {
                let body = format!("INSERT INTO t{} VALUES(new.a)", i + 1);
                let sql = format!("CREATE TRIGGER g{i} AFTER INSERT ON t{i} BEGIN {body}; END");
                db.query(&sql).unwrap();
            }
            // The last table of the chain has no trigger: the chain
            // `t1` to `t100` has the most triggers that run.
            db.query("INSERT INTO t1 VALUES(1)").unwrap();
            let rows = db.query(&format!("SELECT a FROM t{}", MAX_TRIGGER_LEVELS + 1));
            assert_eq!(rows.unwrap().rows.len(), 1);
            // One more trigger: the error, and no row anywhere.
            let error = sql_error(&mut db, "INSERT INTO t0 VALUES(2)");
            assert_eq!(error, "triggers nested too deep");
            let count = db.query("SELECT count(*) FROM t0").unwrap();
            assert_eq!(count.rows, [[Value::Integer(0)]]);
            let count = db.query("SELECT count(*) FROM t1").unwrap();
            assert_eq!(count.rows, [[Value::Integer(1)]]);
        })
        .unwrap()
        .join()
        .unwrap();
}
