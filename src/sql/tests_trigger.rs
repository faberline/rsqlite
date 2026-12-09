//! Tests of the parser: `CREATE TRIGGER` and `DROP TRIGGER`.

use super::ast::TriggerEvent;
use super::*;
use crate::error::Error;

fn one(sql: &str) -> Statement {
    let mut statements = parse(sql).unwrap();
    assert_eq!(statements.len(), 1, "{sql}");
    statements.remove(0)
}

#[test]
fn create_trigger_is_parsed() {
    let sql = "CREATE TRIGGER IF NOT EXISTS g AFTER UPDATE OF a, b ON t FOR EACH ROW \
WHEN new.a > 1 BEGIN INSERT INTO log VALUES (new.a); UPDATE t SET a = 0; \
DELETE FROM t; SELECT 1; END";
    let Statement::CreateTrigger(create) = one(sql) else {
        panic!("not a CREATE TRIGGER");
    };
    assert_eq!(create.name, "g");
    assert!(create.if_not_exists);
    assert_eq!(create.time, TriggerTime::After);
    assert_eq!(
        create.event,
        TriggerEvent::Update(vec!["a".to_string(), "b".to_string()])
    );
    assert_eq!(create.table, "t");
    assert!(create.when.is_some());
    assert_eq!(create.body.len(), 4);
    assert!(matches!(create.body[0], Statement::Insert(_)));
    assert!(matches!(create.body[1], Statement::Update(_)));
    assert!(matches!(create.body[2], Statement::Delete(_)));
    assert!(matches!(create.body[3], Statement::Select(_)));
    assert_eq!(
        create.sql,
        "CREATE TRIGGER g AFTER UPDATE OF a, b ON t FOR EACH ROW WHEN new.a > 1 \
BEGIN INSERT INTO log VALUES (new.a); UPDATE t SET a = 0; DELETE FROM t; SELECT 1; END"
    );
}

#[test]
fn trigger_time_and_event_variants() {
    let parsed = |sql: &str| {
        let Statement::CreateTrigger(create) = one(sql) else {
            panic!("{sql}");
        };
        (create.time, create.event)
    };
    assert_eq!(
        parsed("CREATE TRIGGER g INSERT ON t BEGIN SELECT 1; END"),
        (TriggerTime::Before, TriggerEvent::Insert)
    );
    assert_eq!(
        parsed("CREATE TRIGGER g BEFORE DELETE ON t BEGIN SELECT 1; END"),
        (TriggerTime::Before, TriggerEvent::Delete)
    );
    assert_eq!(
        parsed("CREATE TRIGGER g AFTER UPDATE ON t BEGIN SELECT 1; END"),
        (TriggerTime::After, TriggerEvent::Update(Vec::new()))
    );
}

#[test]
fn trigger_parse_errors() {
    let syntax = [
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1 END",
        "CREATE TRIGGER g AFTER INSERT ON t FOR EACH STATEMENT BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER ON t BEGIN SELECT 1; END",
    ];
    for sql in syntax {
        assert!(matches!(parse(sql), Err(Error::Syntax(_))), "{sql}");
    }
    let unsupported = [
        "CREATE TRIGGER g INSTEAD OF INSERT ON v BEGIN SELECT 1; END",
        "CREATE TRIGGER main.g AFTER INSERT ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER INSERT ON main.t BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN WITH w AS (SELECT 1) SELECT 1; END",
    ];
    for sql in unsupported {
        assert!(matches!(parse(sql), Err(Error::Unsupported(_))), "{sql}");
    }
    for sql in [
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO main.x VALUES (1); END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN REPLACE INTO main.x VALUES (1); END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN UPDATE main.x SET a = 1; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN DELETE FROM main.x; END",
    ] {
        assert!(matches!(parse(sql), Err(Error::Sql(_))), "{sql}");
    }
}

#[test]
fn drop_trigger_is_parsed() {
    assert_eq!(
        one("DROP TRIGGER g"),
        Statement::DropTrigger(DropTrigger {
            name: "g".to_string(),
            if_exists: false,
        })
    );
    assert_eq!(
        one("DROP TRIGGER IF EXISTS g"),
        Statement::DropTrigger(DropTrigger {
            name: "g".to_string(),
            if_exists: true,
        })
    );
}

#[test]
fn a_trigger_and_a_following_statement() {
    let statements =
        parse("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END; SELECT 2").unwrap();
    assert_eq!(statements.len(), 2);
    assert!(matches!(statements[0], Statement::CreateTrigger(_)));
    assert!(matches!(statements[1], Statement::Select(_)));
}

#[test]
fn a_temp_trigger_stays_unsupported() {
    let sql = "CREATE TEMP TRIGGER g AFTER INSERT ON plain BEGIN SELECT 1; END";
    assert!(matches!(parse(sql), Err(Error::Unsupported(_))), "{sql}");
}
