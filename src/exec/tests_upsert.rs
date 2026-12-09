//! Unit tests of the `ON CONFLICT` clauses of `INSERT` (upsert).

use super::upsert::{choose, Action, UpsertClause, UpsertKey};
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
fn do_update_changes_the_row() {
    let mut db = database(SETUP);
    db.query("INSERT INTO t VALUES (9, 99, 9, 9) ON CONFLICT (a) DO UPDATE SET b = 1")
        .unwrap();
    assert_eq!(count(&mut db), Value::Integer(3));
    db.query("INSERT INTO t VALUES (8, 99, 8, 8) ON CONFLICT (a) DO UPDATE SET b = excluded.b + 1")
        .unwrap();
    assert_eq!(count(&mut db), Value::Integer(3));
    let rows = db
        .query("SELECT id, b, c FROM t WHERE a = 99")
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        [[Value::Integer(9), Value::Integer(9), Value::Integer(9)]]
    );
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
        ("ON CONFLICT (a) DO UPDATE SET zz = 1", "no such column: zz"),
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

fn clause(key: UpsertKey) -> UpsertClause {
    UpsertClause {
        key,
        action: Action::Nothing,
    }
}

#[test]
fn choose_unit() {
    let any = || clause(UpsertKey::Any);
    let key1 = || clause(UpsertKey::Key(Some(vec![1])));
    let key23 = || clause(UpsertKey::Key(Some(vec![2, 3])));
    let rowid = (1, None, None);
    let on_1 = (2, Some(vec![1]), None);
    assert_eq!(choose(&[], std::slice::from_ref(&rowid)), None);
    assert_eq!(choose(&[any()], &[]), None);
    assert_eq!(
        choose(&[any()], &[rowid.clone(), on_1.clone()]),
        Some((0, 1))
    );
    assert_eq!(
        choose(&[key1(), any()], &[rowid.clone(), on_1.clone()]),
        Some((0, 2))
    );
    assert_eq!(choose(&[key23(), key1()], &[on_1]), Some((1, 2)));
    assert_eq!(choose(&[key23()], &[rowid]), None);
}
