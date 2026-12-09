//! `CREATE TRIGGER` and `DROP TRIGGER`, compared with the reference program.
//! A trigger does not fire in rsqlite yet: it is stored in the schema, and
//! the reference program reads it and fires it. See `write::Twins`.

use crate::differential::rsqlite_rows;
use crate::reference::{self, Val};
use crate::write::{check, Twins};
use rsqlite::{Database, Value};

/// Two tables and a log. `t` has two rows.
const SETUP: &str = "CREATE TABLE t(a INTEGER, b TEXT); CREATE TABLE log(x); \
    INSERT INTO t VALUES (1, 'x'), (2, 'y');";

#[test]
fn create_trigger_matches_the_reference() {
    let twins = Twins::new("trigger-create", SETUP);
    assert!(
        twins.step("CREATE TRIGGER g1 AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a); END")
    );
    assert!(twins.step(
        "CREATE TRIGGER g2 BEFORE UPDATE OF a, b ON t FOR EACH ROW WHEN old.a > 1 \
         BEGIN UPDATE log SET x = 1; DELETE FROM log WHERE x = 2; SELECT 1; END"
    ));
    assert!(twins.step("CREATE TRIGGER g3 DELETE ON t BEGIN SELECT 1; END"));
    assert!(twins.step("CREATE TRIGGER IF NOT EXISTS g1 AFTER INSERT ON t BEGIN SELECT 1; END"));
    // The stored text of each trigger is the text of SQLite.
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_made_by_rsqlite_fires_in_the_reference() {
    let twins = Twins::new("trigger-fires", SETUP);
    assert!(twins
        .step("CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a * 10); END"));
    // The reference program runs the insert on the file that rsqlite made.
    reference::exec(&twins.ours, "INSERT INTO t VALUES (7, 'z')").unwrap();
    let rows = reference::query(&twins.ours, "SELECT x FROM log ORDER BY rowid").unwrap();
    assert_eq!(rows, vec![vec![Val::Int(70)]]);
    check(&twins.ours);
}

#[test]
fn a_trigger_made_by_the_reference_is_read_by_rsqlite() {
    let setup = "CREATE TABLE t(a); CREATE TABLE log(x); \
        CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a); END;";
    let twins = Twins::new("trigger-read", setup);
    assert!(twins.step("DROP TRIGGER g"));
    twins.compare(&["t", "log"]);

    let twins = Twins::new("trigger-read-table", setup);
    assert!(twins.step("DROP TABLE t"));
    twins.compare(&["log"]);
}

#[test]
fn a_table_with_a_trigger_stays_read_only() {
    let twins = Twins::new("trigger-read-only", SETUP);
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    for sql in [
        "INSERT INTO t VALUES (3, 'q')",
        "UPDATE t SET a = 5",
        "DELETE FROM t",
    ] {
        let message = rsqlite_rows(&twins.ours, sql).unwrap_err();
        assert!(message.starts_with("unsupported"), "{sql}: {message}");
        assert!(message.contains("a trigger"), "{sql}: {message}");
    }
    let count = reference::query(&twins.ours, "SELECT count(*) FROM t").unwrap();
    assert_eq!(count, vec![vec![Val::Int(2)]]);
}

#[test]
fn drop_trigger_matches_the_reference() {
    let twins = Twins::new("trigger-drop", SETUP);
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(twins.step("DROP TRIGGER g"));
    assert!(!twins.step("DROP TRIGGER g"));
    assert!(twins.step("DROP TRIGGER IF EXISTS g"));
    twins.compare(&["t", "log"]);
}

#[test]
fn create_trigger_errors_match_the_reference() {
    let twins = Twins::new("trigger-errors", SETUP);
    assert!(twins.step("CREATE VIEW v AS SELECT a FROM t"));
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    for sql in [
        "CREATE TRIGGER h AFTER INSERT ON nope BEGIN SELECT 1; END",
        "CREATE TRIGGER h AFTER INSERT ON v BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER sqlite_x AFTER INSERT ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER h AFTER INSERT ON t BEGIN INSERT INTO main.log VALUES (1); END",
        "CREATE TRIGGER h AFTER INSERT ON t BEGIN SELECT 1 END",
        "CREATE TRIGGER h AFTER INSERT ON t BEGIN END",
        "CREATE TRIGGER g AFTER INSERT ON nope BEGIN SELECT 1; END",
        "CREATE TRIGGER IF NOT EXISTS g AFTER INSERT ON nope BEGIN SELECT 1; END",
        "CREATE TRIGGER sqlite_x AFTER INSERT ON nope BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER INSERT ON v BEGIN SELECT 1; END",
        "CREATE TRIGGER sqlite_x AFTER INSERT ON sqlite_schema BEGIN SELECT 1; END",
        // A missing name that starts with `sqlite_` is `no such table`.
        "CREATE TRIGGER g AFTER INSERT ON sqlite_nope BEGIN SELECT 1; END",
        // The schema table is a system table.
        "CREATE TRIGGER g AFTER INSERT ON sqlite_master BEGIN SELECT 1; END",
    ] {
        assert!(!twins.step(sql), "{sql}");
    }
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_on_a_temp_table_is_unsupported() {
    let twins = Twins::new("trigger-temp", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("CREATE TEMP TABLE tt(a)").unwrap();
    let error = db
        .query("CREATE TRIGGER g AFTER INSERT ON tt BEGIN SELECT 1; END")
        .unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    // A temp table hides the main table of the same name.
    db.query("CREATE TEMP TABLE t(a)").unwrap();
    let error = db
        .query("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
}

#[test]
fn a_table_name_keeps_its_spelling() {
    let twins = Twins::new("trigger-spelling", SETUP);
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON T BEGIN SELECT 1; END"));
    twins.compare(&["t", "log"]);
    // The trigger goes with the table, whatever its spelling.
    assert!(twins.step("DROP TABLE t"));
    twins.compare(&["log"]);
}

#[test]
fn a_body_with_an_unknown_table_is_accepted() {
    let twins = Twins::new("trigger-unknown-table", SETUP);
    twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO nowhere VALUES (1); END");
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_and_a_table_can_share_a_name() {
    let twins = Twins::new("trigger-names", SETUP);
    assert!(twins.step("CREATE TRIGGER t AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(twins.step("CREATE TRIGGER log AFTER INSERT ON t BEGIN SELECT 1; END"));
    twins.compare(&["t", "log"]);
}

#[test]
fn several_statements_in_one_text() {
    let twins = Twins::new("trigger-several", SETUP);
    let sql = "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; SELECT 2; END; \
        DROP TRIGGER g; SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'";
    assert!(twins.step(sql));
    let count = reference::query(
        &twins.ours,
        "SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'",
    )
    .unwrap();
    assert_eq!(count, vec![vec![Val::Int(0)]]);
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_in_a_transaction_rolls_back() {
    let twins = Twins::new("trigger-rollback", SETUP);
    assert!(twins.step("BEGIN; CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END; ROLLBACK"));
    let count = reference::query(
        &twins.ours,
        "SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'",
    )
    .unwrap();
    assert_eq!(count, vec![vec![Val::Int(0)]]);
    twins.compare(&["t", "log"]);
}

#[test]
fn integrity_check_after_trigger_ddl() {
    let twins = Twins::new("trigger-integrity", SETUP);
    for n in 0..30 {
        assert!(twins.step(&format!(
            "CREATE TRIGGER g{n} AFTER INSERT ON t BEGIN SELECT {n}; END"
        )));
    }
    for n in 0..15 {
        assert!(twins.step(&format!("DROP TRIGGER g{n}")));
    }
    twins.compare(&["t", "log"]);
}

#[test]
fn a_body_that_sqlite_refuses_is_not_stored() {
    // SQLite refuses RETURNING and DEFAULT VALUES in a trigger body. rsqlite
    // must refuse them too: a stored trigger that the reference cannot parse
    // makes the whole file unreadable for it.
    let twins = Twins::new("trigger-refused-body", SETUP);
    for sql in [
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (1) RETURNING x; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN REPLACE INTO log VALUES (1) RETURNING x; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log SELECT a FROM t WHERE 1 RETURNING *; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN UPDATE log SET x=1 RETURNING x; END",
        "CREATE TRIGGER g AFTER UPDATE ON t BEGIN delete from log returning *; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log DEFAULT VALUES; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN REPLACE INTO log DEFAULT VALUES; END",
    ] {
        assert!(!twins.step(sql), "{sql}");
    }
    assert!(twins.step("INSERT INTO t VALUES (3, 'z')"));
    twins.compare(&["t", "log"]);
}
