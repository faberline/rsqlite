//! Bound parameters, compared with the reference program. The reference
//! program runs the same statement with the values written as constants.

use crate::differential::same_names;
use crate::reference::{self, to_val, TempDir, Val};
use crate::write::Twins;
use rsqlite::{Database, QueryResult, Value};
use std::path::Path;

/// One value of each type, with the edge cases of each type.
fn values() -> Vec<Value> {
    vec![
        Value::Null,
        Value::Integer(0),
        Value::Integer(-7),
        Value::Integer(i64::MAX),
        Value::Integer(i64::MIN),
        Value::Real(1.5),
        Value::Real(-0.0),
        Value::Real(1e300),
        Value::Text(String::new()),
        Value::Text("it's".into()),
        Value::Text("日本é".into()),
        Value::Blob(Vec::new()),
        Value::Blob(vec![0, 255]),
    ]
}

/// The five forms of a parameter, as they are written in SQL.
const FORMS: [&str; 5] = ["?", "?1", ":a", "@a", "$a"];

/// The value written as an SQL constant.
fn literal(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Real(r) => format!("{r:?}"),
        Value::Text(text) => format!("'{}'", text.replace('\'', "''")),
        Value::Blob(bytes) => {
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            format!("x'{hex}'")
        }
    }
}

/// The rows of a result, as the reference program shows them.
fn rows(result: &QueryResult) -> Vec<Vec<Val>> {
    result
        .rows
        .iter()
        .map(|row| row.iter().map(to_val).collect())
        .collect()
}

/// A database file with `t(a)` and five rows of different types.
fn table_db(dir: &TempDir) -> std::path::PathBuf {
    let db = dir.file("table.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a); INSERT INTO t VALUES (1), ('it''s'), (x'00ff'), (NULL), (1.5);",
    )
    .unwrap();
    db
}

/// rsqlite runs `sql` with `value` and the reference program runs
/// `constants`. The rows must be equal, or both must refuse with the same
/// message.
fn same_as_constants(db: &Path, sql: &str, value: &Value, constants: &str) {
    let got = Database::open(db)
        .and_then(|mut database| database.query_with(sql, std::slice::from_ref(value)))
        .map(|result| rows(&result))
        .map_err(|e| e.to_string());
    let want = reference::query(db, constants);
    match (&got, &want) {
        (Ok(got), Ok(want)) => assert_eq!(got, want, "{sql} with {value:?}"),
        (Err(got), Err(want)) => assert!(
            want.contains(got),
            "{sql} with {value:?}: `{got}`, reference `{want}`"
        ),
        _ => panic!("{sql} with {value:?}: rsqlite {got:?}, reference {want:?}"),
    }
}

/// rsqlite runs `sql` with `values` on its file and the reference program
/// runs `constants` on the other file. Both must accept the statement, or
/// both must refuse it with the same message.
fn step_as_constants(twins: &Twins, sql: &str, values: &[Value], constants: &str) {
    let want = reference::exec(&twins.theirs, constants);
    let got = Database::open(&twins.ours)
        .and_then(|mut database| database.execute_with(sql, values))
        .map_err(|e| e.to_string());
    assert_eq!(
        got.is_ok(),
        want.is_ok(),
        "{sql} {values:?}: {got:?}, {want:?}"
    );
    if let (Err(got), Err(want)) = (&got, &want) {
        assert!(want.contains(got), "{sql}: `{got}`, reference `{want}`");
    }
}

#[test]
fn parameters_in_select_match_constants() {
    let dir = TempDir::new("params-select");
    let db = table_db(&dir);
    for value in values() {
        for form in FORMS {
            let constant = literal(&value);
            let mut statements = vec![
                format!("SELECT {form}"),
                format!("SELECT {form} + 1"),
                format!("SELECT {form} IS NULL"),
                format!("SELECT a FROM t WHERE a = {form}"),
            ];
            // A form with the same number twice. The second `?` is a new
            // parameter, so only the numbered and named forms repeat.
            if form != "?" {
                statements.push(format!("SELECT {form}, {form} IS NULL"));
            }
            for statement in statements {
                let constants = statement.replace(form, &constant);
                same_as_constants(&db, &statement, &value, &constants);
            }
        }
    }
    same_names(&db, "SELECT ?1, :a");
}

#[test]
fn parameters_in_insert_match_constants() {
    for value in values() {
        for form in FORMS {
            let twins = Twins::new("params-insert", "CREATE TABLE t(id INTEGER PRIMARY KEY, a)");
            let statement = format!("INSERT INTO t(a) VALUES ({form})");
            let constants = statement.replace(form, &literal(&value));
            step_as_constants(&twins, &statement, std::slice::from_ref(&value), &constants);
            twins.compare(&["t"]);
        }
    }
}

#[test]
fn parameters_in_update_match_constants() {
    for value in values() {
        for form in FORMS {
            let twins = Twins::new("params-update", "CREATE TABLE t(id INTEGER PRIMARY KEY, a)");
            assert!(twins.step("INSERT INTO t VALUES (1, 'old')"));
            let statement = format!("UPDATE t SET a = {form} WHERE id = 1");
            let constants = statement.replace(form, &literal(&value));
            step_as_constants(&twins, &statement, std::slice::from_ref(&value), &constants);
            twins.compare(&["t"]);
        }
    }
}

#[test]
fn parameters_in_delete_match_constants() {
    for value in values() {
        for form in FORMS {
            let twins = Twins::new("params-delete", "CREATE TABLE t(id INTEGER PRIMARY KEY, a)");
            assert!(
                twins.step("INSERT INTO t(a) VALUES (1), ('it''s'), (x'00ff'), (NULL), (1.5), (0)")
            );
            let statement = format!("DELETE FROM t WHERE a = {form}");
            let constants = statement.replace(form, &literal(&value));
            step_as_constants(&twins, &statement, std::slice::from_ref(&value), &constants);
            twins.compare(&["t"]);
        }
    }
}

#[test]
fn parameters_in_limit_and_offset_match_constants() {
    let dir = TempDir::new("params-limit");
    let db = dir.file("limit.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a); INSERT INTO t VALUES (0), (1), (2), (3), (4);",
    )
    .unwrap();
    for value in values() {
        for form in FORMS {
            let constant = literal(&value);
            for template in [
                "SELECT a FROM t ORDER BY a LIMIT FORM",
                "SELECT a FROM t ORDER BY a LIMIT 1 OFFSET FORM",
            ] {
                let statement = template.replace("FORM", form);
                let constants = statement.replace(form, &constant);
                same_as_constants(&db, &statement, &value, &constants);
            }
        }
    }
}

#[test]
fn a_parameter_without_a_value_is_null() {
    let dir = TempDir::new("params-null");
    let mut database = Database::open(dir.file("empty.db")).unwrap();
    let result = database.query_with("SELECT ?", &[]).unwrap();
    assert_eq!(result.rows, [[Value::Null]]);
    let result = database
        .query_with("SELECT ?2, :x", &[Value::Integer(1)])
        .unwrap();
    assert_eq!(result.rows, [[Value::Null, Value::Null]]);
}

#[test]
fn execute_with_changes_the_file_as_query_with_does() {
    let dir = TempDir::new("params-execute");
    let db = dir.file("execute.db");
    let mut database = Database::open(&db).unwrap();
    database.execute_with("CREATE TABLE t(a)", &[]).unwrap();
    database
        .execute_with(
            "INSERT INTO t VALUES (?), (?2)",
            &[Value::Integer(5), Value::Text("x".into())],
        )
        .unwrap();
    let result = database.query("SELECT a FROM t ORDER BY rowid").unwrap();
    assert_eq!(
        result.rows,
        [[Value::Integer(5)], [Value::Text("x".into())]]
    );
}
