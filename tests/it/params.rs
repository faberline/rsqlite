//! Bound parameters, compared with the reference program. Each value and
//! each form of a parameter must give the rows, or the same refusal, that the
//! reference gives for the same statement with the value written as a
//! constant.

use crate::differential::same_names;
use crate::reference::{self, parse_quote_output, to_val, TempDir, Val};
use crate::write::Twins;
use rsqlite::{Database, Value};
use std::path::Path;

/// The five forms of a parameter, with one name that is used twice.
const FORMS: [&str; 5] = ["?", "?1", ":a", "@a", "$a"];

/// One value of each class, with the cases that the reference treats apart.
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

/// The value written as SQL text.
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

/// The rows that rsqlite gives for `sql` with the values `params`, or the
/// text of its error.
fn rsqlite_rows_with(db: &Path, sql: &str, params: &[Value]) -> Result<Vec<Vec<Val>>, String> {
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

/// `sql` with the values `params` gives the rows that the reference gives
/// for `constants`, or the same refusal.
fn same_as_constants(db: &Path, sql: &str, params: &[Value], constants: &str) {
    let got = rsqlite_rows_with(db, sql, params);
    let want = reference::query(db, constants);
    match (&got, &want) {
        (Ok(got), Ok(want)) => assert_eq!(got, want, "{sql} with {params:?}"),
        (Err(got), Err(want)) => {
            assert!(want.contains(got), "{sql}: `{got}`, reference `{want}`");
        }
        _ => panic!("{sql} with {params:?}: rsqlite {got:?}, reference {want:?}"),
    }
}

/// rsqlite runs `sql` with the values `params` on its file, and the reference
/// program runs `constants` on the other file. Both must accept it, or both
/// must refuse it with the same message.
fn step_as_constants(twins: &Twins, sql: &str, params: &[Value], constants: &str) {
    let want = reference::exec(&twins.theirs, constants);
    let got = Database::open(&twins.ours)
        .and_then(|mut db| db.execute_with(sql, params))
        .map_err(|e| e.to_string());
    assert_eq!(
        got.is_ok(),
        want.is_ok(),
        "{sql} with {params:?}: {got:?}, {want:?}"
    );
    if let (Err(got), Err(want)) = (&got, &want) {
        assert!(want.contains(got), "{sql}: `{got}`, reference `{want}`");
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
    let shapes = [
        "SELECT {p}",
        "SELECT {p} + 1",
        "SELECT {p}, {p} IS NULL",
        "SELECT a FROM t WHERE a = {p}",
    ];
    for value in values() {
        let constant = literal(&value);
        for form in FORMS {
            for shape in shapes {
                let sql = shape.replace("{p}", form);
                let constants = shape.replace("{p}", &constant);
                // Two copies of the value: a bare `?` used twice is two
                // parameters, and `?1` or a name is one parameter, so both work.
                let params = [value.clone(), value.clone()];
                same_as_constants(&db, &sql, &params, &constants);
            }
        }
    }
}

#[test]
fn parameters_in_insert_match_constants() {
    for value in values() {
        let constant = literal(&value);
        for form in FORMS {
            let twins = Twins::new("params-insert", "CREATE TABLE t(id INTEGER PRIMARY KEY, a)");
            let sql = format!("INSERT INTO t(a) VALUES ({form})");
            let constants = format!("INSERT INTO t(a) VALUES ({constant})");
            step_as_constants(&twins, &sql, std::slice::from_ref(&value), &constants);
            twins.compare(&["t"]);
        }
    }
}

#[test]
fn parameters_in_update_match_constants() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a); INSERT INTO t VALUES (1, 'old');";
    for value in values() {
        let constant = literal(&value);
        for form in FORMS {
            let twins = Twins::new("params-update", setup);
            let sql = format!("UPDATE t SET a = {form} WHERE id = 1");
            let constants = format!("UPDATE t SET a = {constant} WHERE id = 1");
            step_as_constants(&twins, &sql, std::slice::from_ref(&value), &constants);
            twins.compare(&["t"]);
        }
    }
}

#[test]
fn parameters_in_delete_match_constants() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a);
        INSERT INTO t(a) VALUES (1), ('it''s'), (x'00ff'), (NULL), (1.5), (0);";
    for value in values() {
        let constant = literal(&value);
        for form in FORMS {
            let twins = Twins::new("params-delete", setup);
            let sql = format!("DELETE FROM t WHERE a = {form}");
            let constants = format!("DELETE FROM t WHERE a = {constant}");
            step_as_constants(&twins, &sql, std::slice::from_ref(&value), &constants);
            twins.compare(&["t"]);
        }
    }
}

#[test]
fn parameters_in_limit_and_offset_match_constants() {
    let dir = TempDir::new("params-limit");
    let db = dir.file("t.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a); INSERT INTO t VALUES (0), (1), (2), (3), (4);",
    )
    .unwrap();
    for value in values() {
        let constant = literal(&value);
        for form in FORMS {
            let sql = format!("SELECT a FROM t ORDER BY a LIMIT {form}");
            let constants = format!("SELECT a FROM t ORDER BY a LIMIT {constant}");
            same_as_constants(&db, &sql, std::slice::from_ref(&value), &constants);
            let sql = format!("SELECT a FROM t ORDER BY a LIMIT 1 OFFSET {form}");
            let constants = format!("SELECT a FROM t ORDER BY a LIMIT 1 OFFSET {constant}");
            same_as_constants(&db, &sql, std::slice::from_ref(&value), &constants);
        }
    }
}

/// The numbers of the parameters follow the reference: `?` takes the next
/// number, a name takes its own number, and `?3` and `?1` are the same as in
/// the reference program. The reference program binds each number with
/// `.parameter set`.
#[test]
fn numbers_follow_the_reference() {
    let dir = TempDir::new("params-numbers");
    let db = dir.file("t.db");
    let sql = "SELECT ?, ?3, ?, :x, @x, $y, ?1";
    let params: Vec<Value> = (1..=7).map(Value::Integer).collect();
    let script = format!(
        ".mode quote --escape off\n\
         .parameter init\n\
         .parameter set ?1 1\n\
         .parameter set ?3 3\n\
         .parameter set ?4 4\n\
         .parameter set :x 5\n\
         .parameter set @x 6\n\
         .parameter set $y 7\n\
         {sql};\n"
    );
    let theirs = parse_quote_output(&reference::run_script(&db, &script).unwrap()).unwrap();
    let ours = rsqlite_rows_with(&db, sql, &params).unwrap();
    assert_eq!(ours, theirs);
}

#[test]
fn a_parameter_without_a_value_is_null() {
    let dir = TempDir::new("params-null");
    let mut db = Database::open(dir.file("t.db")).unwrap();
    assert_eq!(db.query("SELECT ?").unwrap().rows, [[Value::Null]]);
}

#[test]
fn the_column_name_is_the_text_of_the_parameter() {
    let dir = TempDir::new("params-names");
    same_names(&dir.file("t.db"), "SELECT ?1, :a");
}
