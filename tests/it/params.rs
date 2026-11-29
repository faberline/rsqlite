//! Bound parameters, compared with the reference program. Each form of a
//! parameter gives the same result as the same statement with the value
//! written as a constant.

use crate::differential::same_names;
use crate::reference::{self, to_val, TempDir, Val};
use crate::write::Twins;
use rsqlite::{Database, Value};
use std::path::Path;

/// One value of each type, with the edge cases of each.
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
        Value::Blob(vec![]),
        Value::Blob(vec![0, 255]),
    ]
}

/// The value as a constant in SQL text.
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

/// The rows of `sql` with `params`, as the harness values.
fn rsqlite_rows(db: &Path, sql: &str, params: &[Value]) -> Result<Vec<Vec<Val>>, String> {
    let mut database = Database::open(db).map_err(|e| e.to_string())?;
    let result = database
        .query_with(sql, params)
        .map_err(|e| e.to_string())?;
    Ok(result
        .rows
        .iter()
        .map(|row| row.iter().map(to_val).collect())
        .collect())
}

/// rsqlite runs `sql` with `params`. The reference program runs `constants`,
/// the same statement with the values written in it, on the same file. Both
/// must give the same rows, or both must refuse with the same message.
fn same_as_constants(db: &Path, sql: &str, params: &[Value], constants: &str) {
    let want = reference::query(db, constants);
    let got = rsqlite_rows(db, sql, params);
    match (&got, &want) {
        (Ok(got), Ok(want)) => assert_eq!(got, want, "{sql}"),
        (Err(got), Err(want)) => {
            assert!(
                want.contains(got.as_str()),
                "{sql}: `{got}`, reference `{want}`"
            )
        }
        _ => panic!("{sql}: rsqlite {got:?}, reference {want:?}"),
    }
}

/// The same as `same_as_constants` for a statement that changes the file:
/// rsqlite changes `twins.ours` and the reference program changes
/// `twins.theirs`.
fn step_as_constants(twins: &Twins, sql: &str, params: &[Value], constants: &str) {
    let want = reference::exec(&twins.theirs, constants);
    let got = Database::open(&twins.ours)
        .unwrap()
        .execute_with(sql, params)
        .map_err(|e| e.to_string());
    match (&got, &want) {
        (Ok(()), Ok(())) => {}
        (Err(got), Err(want)) => {
            assert!(
                want.contains(got.as_str()),
                "{sql}: `{got}`, reference `{want}`"
            )
        }
        _ => panic!("{sql}: rsqlite {got:?}, reference {want:?}"),
    }
}

#[test]
fn parameters_in_select_match_constants() {
    let dir = TempDir::new("params-select");
    let db = dir.file("t.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a); INSERT INTO t VALUES (1), ('it''s'), (x'00ff'), (NULL), (1.5);",
    )
    .unwrap();
    for value in values() {
        let lit = literal(&value);
        let params = std::slice::from_ref(&value);
        for form in ["?", "?1", ":a", "@a", "$a"] {
            let mut cases = vec![
                (format!("SELECT {form}"), format!("SELECT {lit}")),
                (format!("SELECT {form} + 1"), format!("SELECT {lit} + 1")),
                (
                    format!("SELECT a FROM t WHERE a = {form}"),
                    format!("SELECT a FROM t WHERE a = {lit}"),
                ),
            ];
            // A plain `?` takes a new number at each use, so the form that
            // uses one value twice is one of the named forms.
            if form != "?" {
                cases.push((
                    format!("SELECT {form}, {form} IS NULL"),
                    format!("SELECT {lit}, {lit} IS NULL"),
                ));
            }
            for (sql, constants) in &cases {
                same_as_constants(&db, sql, params, constants);
            }
        }
    }
}

#[test]
fn parameters_in_insert_update_delete_match_constants() {
    let twins = Twins::new(
        "params-write",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a, b)",
    );
    let cases: [(&str, Vec<Value>, &str); 5] = [
        (
            "INSERT INTO t VALUES (?1, ?2, :c)",
            vec![Value::Integer(1), Value::Text("x".into()), Value::Real(2.5)],
            "INSERT INTO t VALUES (1, 'x', 2.5)",
        ),
        (
            "INSERT INTO t(a) VALUES (?), (?)",
            vec![Value::Integer(7), Value::Integer(8)],
            "INSERT INTO t(a) VALUES (7), (8)",
        ),
        (
            "UPDATE t SET a = ?, b = @b WHERE id = $id",
            vec![
                Value::Text("u".into()),
                Value::Text("v".into()),
                Value::Integer(1),
            ],
            "UPDATE t SET a = 'u', b = 'v' WHERE id = 1",
        ),
        (
            "DELETE FROM t WHERE a = ?",
            vec![Value::Integer(7)],
            "DELETE FROM t WHERE a = 7",
        ),
        (
            "INSERT INTO t(id) VALUES (?)",
            vec![Value::Text("x".into())],
            "INSERT INTO t(id) VALUES ('x')",
        ),
    ];
    for (sql, params, constants) in &cases {
        step_as_constants(&twins, sql, params, constants);
    }
    twins.compare(&["t"]);
}

#[test]
fn parameters_in_limit_and_offset_match_constants() {
    let dir = TempDir::new("params-limit");
    let db = dir.file("t.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (3), (4), (5);",
    )
    .unwrap();
    let cases: [(&str, Vec<Value>, &str); 4] = [
        (
            "SELECT a FROM t ORDER BY a LIMIT ? OFFSET ?",
            vec![Value::Integer(2), Value::Integer(1)],
            "SELECT a FROM t ORDER BY a LIMIT 2 OFFSET 1",
        ),
        (
            "SELECT a FROM t ORDER BY a LIMIT ?2",
            vec![Value::Integer(2), Value::Integer(1)],
            "SELECT a FROM t ORDER BY a LIMIT 1",
        ),
        (
            "SELECT a FROM t ORDER BY a LIMIT ?",
            vec![Value::Integer(-1)],
            "SELECT a FROM t ORDER BY a LIMIT -1",
        ),
        (
            "SELECT a FROM t ORDER BY a LIMIT ?",
            vec![Value::Text("2".into())],
            "SELECT a FROM t ORDER BY a LIMIT '2'",
        ),
    ];
    for (sql, params, constants) in &cases {
        same_as_constants(&db, sql, params, constants);
    }
}

#[test]
fn a_parameter_without_a_value_is_null() {
    let dir = TempDir::new("params-null");
    let mut db = Database::open(dir.file("n.db")).unwrap();
    assert_eq!(db.query("SELECT ?").unwrap().rows, vec![vec![Value::Null]]);
}

#[test]
fn the_column_name_is_the_text_of_the_parameter() {
    let dir = TempDir::new("params-names");
    let db = dir.file("n.db");
    reference::exec(&db, "CREATE TABLE t(a)").unwrap();
    same_names(&db, "SELECT ?1, :a");
}
