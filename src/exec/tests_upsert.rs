//! Unit tests of the `ON CONFLICT ... DO NOTHING` clauses of `INSERT`.

use super::upsert::{skips, UpsertKey};
use crate::value::Value;
use crate::{Database, MemStorage};

const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a UNIQUE, b, c, UNIQUE(b, c)); \
    INSERT INTO t VALUES (1, 10, 1, 1), (2, 20, 2, 2);";

const NO_MATCH: &str = "ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint";

fn database(setup: &str) -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(setup).unwrap();
    db
}

fn sql_error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

fn count(db: &mut Database) -> Value {
    db.query("SELECT count(*) FROM t").unwrap().rows[0][0].clone()
}

#[test]
fn do_nothing_skips_a_conflict_on_the_target() {
    let mut db = database(SETUP);
    db.query("INSERT INTO t VALUES (3, 10, 5, 5) ON CONFLICT (a) DO NOTHING")
        .unwrap();
    assert_eq!(count(&mut db), Value::Integer(2));
    db.query("INSERT INTO t VALUES (3, 10, 5, 5) ON CONFLICT DO NOTHING")
        .unwrap();
    assert_eq!(count(&mut db), Value::Integer(2));
    db.query("INSERT INTO t VALUES (3, 30, 5, 5) ON CONFLICT DO NOTHING")
        .unwrap();
    assert_eq!(count(&mut db), Value::Integer(3));
}

#[test]
fn target_is_checked_first() {
    let mut db = database(SETUP);
    db.query("INSERT INTO t VALUES (1, 20, 5, 5) ON CONFLICT (a) DO NOTHING")
        .unwrap();
    assert_eq!(count(&mut db), Value::Integer(2));
}

#[test]
fn other_conflict_is_an_error() {
    let mut db = database(SETUP);
    assert_eq!(
        sql_error(
            &mut db,
            "INSERT INTO t VALUES (1, 99, 5, 5) ON CONFLICT (a) DO NOTHING"
        ),
        "UNIQUE constraint failed: t.id"
    );
    assert_eq!(
        sql_error(
            &mut db,
            "INSERT INTO t VALUES (3, 11, 1, 1) ON CONFLICT (a) DO NOTHING"
        ),
        "UNIQUE constraint failed: t.b, t.c"
    );
    assert_eq!(count(&mut db), Value::Integer(2));
}

#[test]
fn target_matching() {
    let mut db = database(SETUP);
    db.query("INSERT INTO t VALUES (3, 99, 1, 1) ON CONFLICT (c, b) DO NOTHING")
        .unwrap();
    for target in ["id", "rowid", "OID", "_rowid_"] {
        let sql = format!("INSERT INTO t VALUES (1, 99, 7, 7) ON CONFLICT ({target}) DO NOTHING");
        db.query(&sql).unwrap();
    }
    assert_eq!(count(&mut db), Value::Integer(2));
    for target in ["b", "a, a", "id, a"] {
        let sql = format!("INSERT INTO t VALUES (9, 99, 9, 9) ON CONFLICT ({target}) DO NOTHING");
        assert_eq!(sql_error(&mut db, &sql), NO_MATCH, "{sql}");
    }
    assert_eq!(
        sql_error(
            &mut db,
            "INSERT INTO t VALUES (9, 99, 9, 9) ON CONFLICT (zz) DO NOTHING"
        ),
        "no such column: zz"
    );
    assert_eq!(count(&mut db), Value::Integer(2));
}

#[test]
fn do_update_is_unsupported() {
    let mut db = database(SETUP);
    let message = sql_error(
        &mut db,
        "INSERT INTO t VALUES (9, 99, 9, 9) ON CONFLICT (a) DO UPDATE SET b = 1",
    );
    assert!(message.starts_with("unsupported"), "{message}");
    assert!(message.contains("ON CONFLICT DO UPDATE"), "{message}");
    assert_eq!(count(&mut db), Value::Integer(2));
}

#[test]
fn target_where_names_are_columns_of_the_table() {
    let mut db = database(SETUP);
    db.query("INSERT INTO t VALUES (3, 10, 7, 7) ON CONFLICT (a) WHERE t.a > 0 DO NOTHING")
        .unwrap();
    let cases = [
        (
            "ON CONFLICT (a) WHERE zz > 0 DO NOTHING",
            "no such column: zz",
        ),
        (
            "ON CONFLICT (zz) WHERE qq > 0 DO NOTHING",
            "no such column: zz",
        ),
        (
            "ON CONFLICT (b) WHERE qq > 0 DO NOTHING",
            "no such column: qq",
        ),
        (
            "ON CONFLICT (a) WHERE qq > 0 DO UPDATE SET b = 1",
            "no such column: qq",
        ),
    ];
    for (clause, message) in cases {
        let sql = format!("INSERT INTO t VALUES (9, 99, 9, 9) {clause}");
        assert_eq!(sql_error(&mut db, &sql), message, "{sql}");
    }
    assert_eq!(count(&mut db), Value::Integer(2));
}

#[test]
fn a_column_named_rowid_is_the_column() {
    let mut db = database("CREATE TABLE u(rowid, x UNIQUE)");
    assert_eq!(
        sql_error(
            &mut db,
            "INSERT INTO u VALUES (1, 2) ON CONFLICT (rowid) DO NOTHING"
        ),
        NO_MATCH
    );
}

#[test]
fn skips_unit() {
    assert!(!skips(&[], &[(1, None, None)]));
    assert!(!skips(&[UpsertKey::Any], &[]));
    assert!(skips(&[UpsertKey::Any], &[(1, None, None)]));
    let index = UpsertKey::Key(Some(vec![1]));
    assert!(!skips(std::slice::from_ref(&index), &[(1, None, None)]));
    assert!(skips(
        &[index],
        &[(1, None, None), (2, Some(vec![1]), None)]
    ));
}
