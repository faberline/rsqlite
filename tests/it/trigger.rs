//! `CREATE TRIGGER` and `DROP TRIGGER`, compared with the reference program.
//! A trigger does not fire in rsqlite yet: these tests check the schema
//! rows, the errors, and that the reference program reads and fires them.

use crate::reference::{self, Val};
use crate::write::Twins;
use rsqlite::{Database, Value};

/// The tables of most tests.
const SETUP: &str = "CREATE TABLE t(a INTEGER, b TEXT); CREATE TABLE log(x); \
INSERT INTO t VALUES (1, 'x'), (2, 'y');";

/// The number of trigger rows of rsqlite's file.
fn count(db: &mut Database) -> Value {
    db.query("SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'")
        .unwrap()
        .rows[0][0]
        .clone()
}

#[test]
fn create_trigger_matches_the_reference() {
    let twins = Twins::new("trigger_create", SETUP);
    assert!(
        twins.step("CREATE TRIGGER g1 AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a); END")
    );
    assert!(twins.step(
        "CREATE TRIGGER g2 BEFORE UPDATE OF a, b ON t FOR EACH ROW WHEN old.a > 1 \
BEGIN UPDATE log SET x = 1; DELETE FROM log WHERE x = 2; SELECT 1; END"
    ));
    assert!(twins.step("CREATE TRIGGER g3 DELETE ON t BEGIN SELECT 1; END"));
    assert!(twins.step("CREATE TRIGGER IF NOT EXISTS g1 AFTER INSERT ON t BEGIN SELECT 1; END"));
    // The stored text is the format of SQLite: the rows are equal.
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_made_by_rsqlite_fires_in_the_reference() {
    let twins = Twins::new("trigger_fires", SETUP);
    assert!(twins
        .step("CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a * 10); END"));
    reference::exec(&twins.theirs, "INSERT INTO t VALUES (7, 'z')").unwrap();
    let rows = reference::query(&twins.theirs, "SELECT x FROM log").unwrap();
    assert_eq!(rows, [[Val::Int(70)]]);
}

#[test]
fn a_trigger_made_by_the_reference_is_read_by_rsqlite() {
    let setup = "CREATE TABLE t(a); CREATE TABLE log(x); \
CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a); END;";
    let twins = Twins::new("trigger_read_drop", setup);
    assert!(twins.step("DROP TRIGGER g"));
    twins.compare(&["t", "log"]);

    let twins = Twins::new("trigger_read_table", setup);
    assert!(twins.step("DROP TABLE t"));
    twins.compare(&["log"]);
}

#[test]
fn a_table_with_a_trigger_stays_read_only() {
    let twins = Twins::new("trigger_read_only", SETUP);
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    let mut db = Database::open(&twins.ours).unwrap();
    for sql in [
        "INSERT INTO t VALUES (3, 'q')",
        "UPDATE t SET a = 5",
        "DELETE FROM t",
    ] {
        let error = db.query(sql).unwrap_err().to_string();
        assert!(
            error.starts_with("unsupported") && error.contains("a trigger"),
            "{sql}: {error}"
        );
    }
    assert_eq!(
        db.query("SELECT count(*) FROM t").unwrap().rows[0][0],
        Value::Integer(2)
    );
}

#[test]
fn drop_trigger_matches_the_reference() {
    let twins = Twins::new("trigger_drop", SETUP);
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(twins.step("DROP TRIGGER g"));
    assert!(!twins.step("DROP TRIGGER g"));
    assert!(twins.step("DROP TRIGGER IF EXISTS g"));
    twins.compare(&["t", "log"]);
}

#[test]
fn create_trigger_errors_match_the_reference() {
    let twins = Twins::new("trigger_errors", SETUP);
    assert!(!twins.step("CREATE TRIGGER g AFTER INSERT ON nope BEGIN SELECT 1; END"));
    assert!(twins.step("CREATE VIEW v AS SELECT a FROM t"));
    assert!(!twins.step("CREATE TRIGGER g AFTER INSERT ON v BEGIN SELECT 1; END"));
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(!twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(!twins.step("CREATE TRIGGER sqlite_x AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(!twins
        .step("CREATE TRIGGER h AFTER INSERT ON t BEGIN INSERT INTO main.log VALUES (1); END"));
    assert!(!twins.step("CREATE TRIGGER h AFTER INSERT ON t BEGIN SELECT 1 END"));
    assert!(!twins.step("CREATE TRIGGER h AFTER INSERT ON t BEGIN END"));
    twins.compare(&["t", "log"]);
}

#[test]
fn a_body_with_an_unknown_table_is_accepted() {
    let twins = Twins::new("trigger_unknown_body", SETUP);
    // Both accept or both refuse: the check in `step` decides.
    twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO nowhere VALUES (1); END");
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_and_a_table_can_share_a_name() {
    let twins = Twins::new("trigger_same_names", SETUP);
    assert!(twins.step("CREATE TRIGGER t AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(twins.step("CREATE TRIGGER log AFTER INSERT ON t BEGIN SELECT 1; END"));
    twins.compare(&["t", "log"]);
}

#[test]
fn several_statements_in_one_text() {
    let twins = Twins::new("trigger_several", SETUP);
    let text = "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; SELECT 2; END; \
DROP TRIGGER g; SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'";
    let mut db = Database::open(&twins.ours).unwrap();
    assert_eq!(db.query(text).unwrap().rows[0][0], Value::Integer(0));
    reference::exec(&twins.theirs, text).unwrap();
    let rows = reference::query(&twins.theirs, text).unwrap();
    assert_eq!(rows, [[Val::Int(0)]]);
}

#[test]
fn a_trigger_in_a_transaction_rolls_back() {
    let twins = Twins::new("trigger_rollback", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap();
    db.query("ROLLBACK").unwrap();
    assert_eq!(count(&mut db), Value::Integer(0));
    twins.compare(&["t", "log"]);
}

#[test]
fn integrity_check_after_trigger_ddl() {
    let twins = Twins::new("trigger_integrity", SETUP);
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
