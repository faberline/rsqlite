//! Tests of `CREATE INDEX` and `DROP INDEX` on a database file.

use std::path::PathBuf;

use crate::btree::{insert_row, max_rowid, IndexCursor, IndexPage};
use crate::db::Database;
use crate::format::encode_record;
use crate::schema::{read_schema, SCHEMA_ROOT_PAGE};
use crate::storage::Pager;
use crate::value::Value;

/// A database file that a test removes at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let path =
            std::env::temp_dir().join(format!("rsqlite-index-{}-{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("db-journal"));
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

/// The schema cookie: the four bytes at offset 40 of the file.
fn cookie(path: &PathBuf) -> u32 {
    let bytes = std::fs::read(path).unwrap();
    u32::from_be_bytes([bytes[40], bytes[41], bytes[42], bytes[43]])
}

#[test]
fn create_index_adds_a_schema_row() {
    let scratch = Scratch::new("row");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a, b); INSERT INTO t VALUES (1,'x'),(2,'y'); CREATE INDEX i ON t(b)")
        .unwrap();
    let rows = db
        .query("SELECT type, name, tbl_name, sql FROM sqlite_schema WHERE type = 'index'")
        .unwrap()
        .rows;
    let want = vec![vec![
        text("index"),
        text("i"),
        text("t"),
        text("CREATE INDEX i ON t(b)"),
    ]];
    assert_eq!(rows, want);
}

#[test]
fn the_index_holds_each_row() {
    let scratch = Scratch::new("holds");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a, b); INSERT INTO t VALUES (1,'x'),(2,'y'); CREATE INDEX i ON t(b)")
        .unwrap();
    drop(db);
    let mut pager = Pager::open(&scratch.0).unwrap();
    let entries = read_schema(&mut pager).unwrap();
    let index = entries.iter().find(|e| e.name == "i").unwrap();
    let mut cursor = IndexCursor::new(index.root_page);
    let mut got = Vec::new();
    while let Some(entry) = cursor.next_entry(&mut pager).unwrap() {
        got.push(entry);
    }
    assert_eq!(got, vec![(vec![text("x")], 1), (vec![text("y")], 2)]);
}

#[test]
fn a_unique_index_with_a_duplicate_fails_and_changes_nothing() {
    let scratch = Scratch::new("unique");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a,b); INSERT INTO t VALUES (1,2),(1,2)")
        .unwrap();
    let error = db.query("CREATE UNIQUE INDEX i ON t(a,b)").unwrap_err();
    assert_eq!(error.to_string(), "UNIQUE constraint failed: t.a, t.b");
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'index'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
}

#[test]
fn nulls_are_not_duplicates() {
    let scratch = Scratch::new("nulls");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a); INSERT INTO t VALUES (NULL),(NULL)")
        .unwrap();
    db.query("CREATE UNIQUE INDEX i ON t(a)").unwrap();
}

#[test]
fn index_errors() {
    let scratch = Scratch::new("errors");
    let mut db = Database::open(&scratch.0).unwrap();
    let message = |db: &mut Database, sql: &str| db.query(sql).unwrap_err().to_string();
    assert_eq!(
        message(&mut db, "CREATE INDEX i ON nope(a)"),
        "no such table: main.nope"
    );
    db.query("CREATE TABLE t(a); CREATE INDEX i ON t(a)")
        .unwrap();
    assert_eq!(
        message(&mut db, "CREATE INDEX i ON t(a)"),
        "index i already exists"
    );
    db.query("CREATE INDEX IF NOT EXISTS i ON t(a)").unwrap();
    let count = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'index'")
        .unwrap()
        .rows;
    assert_eq!(count, vec![vec![Value::Integer(1)]]);
    assert_eq!(
        message(&mut db, "CREATE INDEX j ON t(zzz)"),
        "no such column: zzz"
    );
    assert_eq!(
        message(&mut db, "CREATE INDEX t ON t(a)"),
        "there is already a table named t"
    );
    assert_eq!(
        message(&mut db, "CREATE INDEX sqlite_x ON t(a)"),
        "object name reserved for internal use: sqlite_x"
    );
    assert_eq!(
        message(&mut db, "CREATE INDEX k ON sqlite_schema(name)"),
        "table sqlite_schema may not be indexed"
    );
    assert_eq!(message(&mut db, "DROP INDEX nope"), "no such index: nope");
    db.query("DROP INDEX IF EXISTS nope").unwrap();
}

#[test]
fn drop_index_removes_the_row_and_frees_the_pages() {
    let scratch = Scratch::new("drop");
    let mut db = Database::open(&scratch.0).unwrap();
    let mut sql = String::from("CREATE TABLE t(a TEXT); BEGIN;");
    for n in 0..2000 {
        sql += &format!("INSERT INTO t VALUES ('{n:0200}');");
    }
    sql += "COMMIT;";
    db.query(&sql).unwrap();
    db.query("CREATE INDEX i ON t(a)").unwrap();
    db.query("DROP INDEX i").unwrap();
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'index'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
    let error = db.query("DROP INDEX i").unwrap_err();
    assert_eq!(error.to_string(), "no such index: i");
    db.query("DROP INDEX IF EXISTS i").unwrap();
    drop(db);
    let pager = Pager::open(&scratch.0).unwrap();
    assert!(pager.header().freelist_pages > 0);
}

#[test]
fn the_schema_cookie_changes() {
    let scratch = Scratch::new("cookie");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a)").unwrap();
    let before = cookie(&scratch.0);
    db.query("CREATE INDEX i ON t(a)").unwrap();
    let created = cookie(&scratch.0);
    db.query("DROP INDEX i").unwrap();
    let dropped = cookie(&scratch.0);
    assert_eq!(created, before + 1);
    assert_eq!(dropped, created + 1);
}

#[test]
fn an_automatic_index_cannot_be_dropped() {
    let scratch = Scratch::new("auto");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a)").unwrap();
    drop(db);
    // An automatic index has a schema row with no SQL text (the NULL below).
    let mut pager = Pager::open(&scratch.0).unwrap();
    pager.begin().unwrap();
    let root = pager.allocate_page().unwrap();
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    let empty = IndexPage::Leaf(Vec::new()).encode(root, size, usable);
    pager.write_page(root, empty.unwrap_or_default()).unwrap();
    let row = [
        text("index"),
        text("sqlite_autoindex_t_1"),
        text("t"),
        Value::Integer(i64::from(root)),
        Value::Null,
    ];
    let rowid = max_rowid(&mut pager, SCHEMA_ROOT_PAGE)
        .unwrap()
        .map_or(1, |max| max + 1);
    insert_row(&mut pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row)).unwrap();
    pager.commit().unwrap();
    drop(pager);

    let mut db = Database::open(&scratch.0).unwrap();
    let error = db.query("DROP INDEX sqlite_autoindex_t_1").unwrap_err();
    assert_eq!(
        error.to_string(),
        "index associated with UNIQUE or PRIMARY KEY constraint cannot be dropped"
    );
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'index'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)]]);
}

/// The entries of the index `name` in the file, in index order.
fn index_entries(path: &PathBuf, name: &str) -> Vec<(Vec<Value>, i64)> {
    let mut pager = Pager::open(path).unwrap();
    let entries = read_schema(&mut pager).unwrap();
    let index = entries.iter().find(|e| e.name == name).unwrap();
    let mut cursor = IndexCursor::new(index.root_page);
    let mut got = Vec::new();
    while let Some(entry) = cursor.next_entry(&mut pager).unwrap() {
        got.push(entry);
    }
    got
}

#[test]
fn insert_delete_update_keep_the_index() {
    let scratch = Scratch::new("keep");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query(
        "CREATE TABLE t(a, b); CREATE INDEX i ON t(b); \
         INSERT INTO t VALUES (1,'x'),(2,'y'),(3,'z'); \
         UPDATE t SET b = 'w' WHERE a = 2; DELETE FROM t WHERE a = 1;",
    )
    .unwrap();
    drop(db);
    let want = vec![(vec![text("w")], 2), (vec![text("z")], 3)];
    assert_eq!(index_entries(&scratch.0, "i"), want);
}

#[test]
fn a_rowid_change_moves_the_entry() {
    let scratch = Scratch::new("moves");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, b); CREATE INDEX i ON t(b); \
         INSERT INTO t VALUES (1,'x'); UPDATE t SET id = 5;",
    )
    .unwrap();
    drop(db);
    assert_eq!(index_entries(&scratch.0, "i"), vec![(vec![text("x")], 5)]);
}

#[test]
fn a_unique_index_gives_the_reference_error() {
    let scratch = Scratch::new("reference-error");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a, b); CREATE UNIQUE INDEX i ON t(a, b); INSERT INTO t VALUES (1, 2)")
        .unwrap();
    let error = db.query("INSERT INTO t VALUES (1, 2)").unwrap_err();
    assert_eq!(error.to_string(), "UNIQUE constraint failed: t.a, t.b");
    let rows = db.query("SELECT count(*) FROM t").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)]]);
    // The first row of the statement is rolled back with the second one.
    let error = db.query("INSERT INTO t VALUES (7, 8), (1, 2)").unwrap_err();
    assert_eq!(error.to_string(), "UNIQUE constraint failed: t.a, t.b");
    let rows = db.query("SELECT count(*) FROM t WHERE a = 7").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
    drop(db);
    assert_eq!(index_entries(&scratch.0, "i").len(), 1);
}

#[test]
fn a_unique_index_and_nulls_in_an_update() {
    let scratch = Scratch::new("unique-update");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE u(a, b); CREATE UNIQUE INDEX j ON u(a, b); INSERT INTO u VALUES (1, 2), (1, 3)")
        .unwrap();
    let error = db.query("UPDATE u SET b = 2 WHERE b = 3").unwrap_err();
    assert_eq!(error.to_string(), "UNIQUE constraint failed: u.a, u.b");
    let rows = db.query("SELECT a, b FROM u ORDER BY b").unwrap().rows;
    let want = vec![
        vec![Value::Integer(1), Value::Integer(2)],
        vec![Value::Integer(1), Value::Integer(3)],
    ];
    assert_eq!(rows, want);

    // A NULL in the new key never conflicts.
    db.query("CREATE TABLE v(a, b); CREATE UNIQUE INDEX k ON v(a, b); INSERT INTO v VALUES (1, 2), (NULL, 3); UPDATE v SET b = 2 WHERE b = 3")
        .unwrap();
    let rows = db.query("SELECT a, b FROM v ORDER BY rowid").unwrap().rows;
    let want = vec![
        vec![Value::Integer(1), Value::Integer(2)],
        vec![Value::Null, Value::Integer(2)],
    ];
    assert_eq!(rows, want);
    // Two NULLs in a new key never conflict either.
    db.query("INSERT INTO v VALUES (NULL, 2), (NULL, 2)")
        .unwrap();
}

#[test]
fn an_index_that_rsqlite_cannot_change() {
    let scratch = Scratch::new("expression");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a)").unwrap();
    drop(db);
    // An index on an expression, which rsqlite cannot read: its row is added by hand.
    let mut pager = Pager::open(&scratch.0).unwrap();
    pager.begin().unwrap();
    let root = pager.allocate_page().unwrap();
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    let empty = IndexPage::Leaf(Vec::new()).encode(root, size, usable);
    pager.write_page(root, empty.unwrap_or_default()).unwrap();
    let row = [
        text("index"),
        text("i"),
        text("t"),
        Value::Integer(i64::from(root)),
        text("CREATE INDEX i ON t(a+1)"),
    ];
    let rowid = max_rowid(&mut pager, SCHEMA_ROOT_PAGE)
        .unwrap()
        .map_or(1, |max| max + 1);
    insert_row(&mut pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row)).unwrap();
    pager.commit().unwrap();
    drop(pager);

    let mut db = Database::open(&scratch.0).unwrap();
    let error = db.query("INSERT INTO t VALUES (1)").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("a change to a table with an index that rsqlite cannot change"),
        "{error}"
    );
}

#[test]
fn a_unique_and_a_key_make_automatic_indexes() {
    let scratch = Scratch::new("autoindex");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a UNIQUE, b TEXT PRIMARY KEY, c, UNIQUE(c, a))")
        .unwrap();
    // The automatic indexes have no SQL text, and their names count the keys.
    let rows = db
        .query("SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY rowid")
        .unwrap()
        .rows;
    let names: Vec<Value> = rows.iter().map(|row| row[1].clone()).collect();
    assert_eq!(
        names,
        [
            text("t"),
            text("sqlite_autoindex_t_1"),
            text("sqlite_autoindex_t_2"),
            text("sqlite_autoindex_t_3"),
        ]
    );
    assert_eq!(rows[1][3], Value::Null);
    assert_eq!(rows[0][2], text("t"));

    // Duplicates give the error of the key; NULL never conflicts.
    db.query("INSERT INTO t VALUES (1, 'x', 2), (NULL, 'y', 2), (NULL, 'z', 2)")
        .unwrap();
    let error = db.query("INSERT INTO t VALUES (1, 'q', 9)").unwrap_err();
    assert_eq!(error.to_string(), "UNIQUE constraint failed: t.a");
    let error = db.query("INSERT INTO t VALUES (7, 'x', 9)").unwrap_err();
    assert_eq!(error.to_string(), "UNIQUE constraint failed: t.b");
    let rows = db.query("SELECT count(*) FROM t").unwrap().rows;
    assert_eq!(rows, [vec![Value::Integer(3)]]);
}
