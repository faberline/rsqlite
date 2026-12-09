//! Parser tests of `CREATE TRIGGER` and `DROP TRIGGER`.

use super::ast::TriggerEvent;
use super::{parse, CreateTrigger, DropTrigger, Statement, TriggerTime};
use crate::error::Error;

fn one(sql: &str) -> Statement {
    let mut statements = parse(sql).unwrap();
    assert_eq!(statements.len(), 1, "{sql}");
    statements.remove(0)
}

fn trigger(sql: &str) -> CreateTrigger {
    let Statement::CreateTrigger(create) = one(sql) else {
        panic!("{sql}")
    };
    create
}

#[test]
fn create_trigger_is_parsed() {
    let sql = "CREATE TRIGGER IF NOT EXISTS g AFTER UPDATE OF a, b ON t FOR EACH ROW \
        WHEN new.a > 1 BEGIN INSERT INTO log VALUES (new.a); UPDATE t SET a = 0; \
        DELETE FROM t; SELECT 1; END";
    let create = trigger(sql);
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
        "CREATE TRIGGER g AFTER UPDATE OF a, b ON t FOR EACH ROW WHEN new.a > 1 BEGIN \
         INSERT INTO log VALUES (new.a); UPDATE t SET a = 0; DELETE FROM t; SELECT 1; END"
    );
}

#[test]
fn trigger_time_and_event_variants() {
    let no_time = trigger("CREATE TRIGGER g INSERT ON t BEGIN SELECT 1; END");
    assert_eq!(no_time.time, TriggerTime::Before);
    assert_eq!(no_time.event, TriggerEvent::Insert);
    assert!(!no_time.if_not_exists);
    assert!(no_time.when.is_none());
    let delete = trigger("CREATE TRIGGER g BEFORE DELETE ON t BEGIN SELECT 1; END");
    assert_eq!(delete.time, TriggerTime::Before);
    assert_eq!(delete.event, TriggerEvent::Delete);
    let update = trigger("CREATE TRIGGER g AFTER UPDATE ON t BEGIN SELECT 1; END");
    assert_eq!(update.event, TriggerEvent::Update(Vec::new()));
    let instead = trigger("CREATE TRIGGER g INSTEAD OF UPDATE OF b ON v BEGIN SELECT 1; END");
    assert_eq!(instead.time, TriggerTime::Instead);
    assert_eq!(instead.event, TriggerEvent::Update(vec!["b".to_string()]));
}

#[test]
fn a_trigger_body_has_no_schema_name_and_no_with() {
    let parse_error = |sql: &str| parse(sql).unwrap_err();
    assert_eq!(
        parse_error("CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO main.x VALUES (1); END"),
        Error::Sql(
            "qualified table names are not allowed on INSERT, UPDATE, and DELETE statements within triggers"
                .to_string()
        )
    );
    assert_eq!(
        parse_error("CREATE TRIGGER g AFTER DELETE ON t BEGIN DELETE FROM temp.x; END"),
        Error::Sql(
            "qualified table names are not allowed on INSERT, UPDATE, and DELETE statements within triggers"
                .to_string()
        )
    );
    assert!(matches!(
        parse_error("CREATE TRIGGER g AFTER INSERT ON t BEGIN WITH w AS (SELECT 1) SELECT 1; END"),
        Error::Unsupported(_)
    ));
}

#[test]
fn trigger_parse_errors() {
    for sql in [
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1 END",
        "CREATE TRIGGER g AFTER INSERT ON t FOR EACH STATEMENT BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER INSERT ON t",
    ] {
        assert!(matches!(parse(sql), Err(Error::Syntax(_))), "{sql}");
    }
    assert!(matches!(
        parse("CREATE TRIGGER g INSTEAD INSERT ON v BEGIN SELECT 1; END"),
        Err(Error::Syntax(_))
    ));
    assert!(matches!(
        parse("CREATE TRIGGER main.g AFTER INSERT ON t BEGIN SELECT 1; END"),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        parse("CREATE TRIGGER g AFTER INSERT ON main.t BEGIN SELECT 1; END"),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn drop_trigger_is_parsed() {
    let plain = one("DROP TRIGGER g");
    assert_eq!(
        plain,
        Statement::DropTrigger(DropTrigger {
            name: "g".to_string(),
            if_exists: false,
        })
    );
    let if_exists = one("DROP TRIGGER IF EXISTS g");
    assert_eq!(
        if_exists,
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
fn every_kind_of_body_statement_parses() {
    let create = trigger(
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN REPLACE INTO log VALUES (1); \
         VALUES (2); UPDATE log SET x = 1; END",
    );
    assert_eq!(create.body.len(), 3);
    assert!(matches!(create.body[0], Statement::Insert(_)));
    assert!(matches!(create.body[1], Statement::Select(_)));
    assert!(matches!(create.body[2], Statement::Update(_)));
}

#[test]
fn a_qualified_update_in_a_body_is_refused() {
    let error =
        parse("CREATE TRIGGER g AFTER INSERT ON t BEGIN UPDATE main.t SET a = 1; END").unwrap_err();
    assert!(matches!(error, Error::Sql(ref m) if m.starts_with("qualified table names")));
}

#[test]
fn a_temp_trigger_is_unsupported() {
    let create = parse("CREATE TEMP TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; SELECT 2; END");
    assert!(matches!(create, Err(Error::Unsupported(_))));
}

#[test]
fn drop_trigger_with_a_schema_name_is_unsupported() {
    assert!(matches!(
        parse("DROP TRIGGER main.g"),
        Err(Error::Unsupported(_))
    ));
}

fn body_error(body: &str) -> String {
    let sql = format!("CREATE TRIGGER g AFTER INSERT ON t BEGIN {body}; END");
    parse(&sql).unwrap_err().to_string()
}

#[test]
fn returning_in_a_body_is_refused_as_in_sqlite() {
    let refused = "cannot use RETURNING in a trigger";
    assert_eq!(
        body_error("INSERT INTO log VALUES (1) RETURNING x"),
        refused
    );
    assert_eq!(
        body_error("REPLACE INTO log VALUES (1) RETURNING x"),
        refused
    );
    assert_eq!(
        body_error("INSERT INTO log SELECT a FROM t WHERE 1 RETURNING *"),
        refused
    );
    assert_eq!(
        body_error("INSERT INTO main.log VALUES (1) RETURNING x"),
        refused
    );
    assert_eq!(
        body_error("UPDATE log SET x = 1 RETURNING x"),
        "near \"RETURNING\": syntax error"
    );
    assert_eq!(
        body_error("UPDATE main.log SET x = 1 RETURNING x"),
        "near \"RETURNING\": syntax error"
    );
    assert_eq!(
        body_error("delete from log returning *"),
        "near \"returning\": syntax error"
    );
}

#[test]
fn default_values_in_a_body_is_a_syntax_error() {
    for body in [
        "INSERT INTO log DEFAULT VALUES",
        "REPLACE INTO log DEFAULT VALUES",
        "INSERT INTO main.log DEFAULT VALUES",
        "INSERT INTO log DEFAULT VALUES RETURNING x",
    ] {
        assert_eq!(body_error(body), "near \"DEFAULT\": syntax error", "{body}");
    }
    assert_eq!(
        body_error("insert into log default values"),
        "near \"default\": syntax error"
    );
}

/// The result columns of the first body statement of the trigger `sql`, when
/// that statement is a `SELECT`.
fn first_columns(sql: &str) -> Vec<super::Expr> {
    let mut columns = Vec::new();
    if let Statement::Select(select) = &trigger(sql).body[0] {
        for column in &select.columns {
            if let super::ResultColumn::Expr { expr, .. } = column {
                columns.push(expr.clone());
            }
        }
    }
    columns
}

#[test]
fn raise_parses_in_a_trigger() {
    use super::ConflictAction::{Abort, Fail, Ignore, Rollback};
    use super::Expr;
    use crate::Value;
    let raise = |action, message: Option<Value>| Expr::Raise {
        action,
        message: message.map(|value| Box::new(Expr::Literal(value))),
    };
    let sql = "CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT RAISE(IGNORE), \
        raise(abort, 'x'), RAISE(FAIL, 1), RAISE(ROLLBACK, NULL); END";
    assert_eq!(
        first_columns(sql),
        [
            raise(Ignore, None),
            raise(Abort, Some(Value::Text("x".into()))),
            raise(Fail, Some(Value::Integer(1))),
            raise(Rollback, Some(Value::Null)),
        ]
    );
    let create =
        trigger("CREATE TRIGGER g BEFORE INSERT ON t WHEN RAISE(IGNORE) BEGIN SELECT 1; END");
    assert_eq!(create.when, Some(raise(Ignore, None)));
    // A column named `raise` stays a column.
    let columns =
        first_columns("CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT *, raise FROM t; END");
    assert!(matches!(&columns[..], [Expr::Column { name, .. }] if name == "raise"));
    // The helper gives no column for a body that does not start with a `SELECT`.
    let delete = "CREATE TRIGGER g BEFORE INSERT ON t BEGIN DELETE FROM t; END";
    assert!(first_columns(delete).is_empty());
}

#[test]
fn raise_errors() {
    let body =
        |raise: &str| format!("CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT {raise}; END");
    for (raise, near) in [
        ("RAISE(ABORT)", ")"),
        ("RAISE(IGNORE, 'x')", ","),
        ("RAISE(FOO, 'x')", "FOO"),
    ] {
        let want = Error::Syntax(format!("near \"{near}\": syntax error"));
        assert_eq!(parse(&body(raise)), Err(want), "{raise}");
    }
    let outside = Error::Sql("RAISE() may only be used within a trigger-program".to_string());
    for sql in [
        "SELECT RAISE(IGNORE)",
        "UPDATE t SET a = RAISE(ABORT, 'x')",
        "SELECT 1; CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT 1; END; SELECT RAISE(IGNORE)",
    ] {
        assert_eq!(parse(sql), Err(outside.clone()), "{sql}");
    }
}
