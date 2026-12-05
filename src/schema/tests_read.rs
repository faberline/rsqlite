//! The schema reader, with files from the reference program.

use crate::reference::{self, TempDir, Val};
use crate::schema::{find_table, read_schema, ObjectKind, SchemaEntry};
use crate::storage::Pager;
use std::path::Path;

/// The schema rows from the reference program, as entries.
fn reference_schema(db: &Path) -> Vec<SchemaEntry> {
    let sql =
        "SELECT rowid, type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid;";
    let text = |v: &Val| {
        #[rustfmt::skip]
        let Val::Text(t) = v else { panic!("not text: {v}") };
        t.clone()
    };
    let int = |v: &Val| {
        #[rustfmt::skip]
        let Val::Int(i) = v else { panic!("not an integer: {v}") };
        *i
    };
    reference::query(db, sql)
        .unwrap()
        .iter()
        .map(|row| SchemaEntry {
            rowid: int(&row[0]),
            kind: match text(&row[1]).as_str() {
                "table" => ObjectKind::Table,
                "index" => ObjectKind::Index,
                "view" => ObjectKind::View,
                _ => ObjectKind::Trigger,
            },
            name: text(&row[2]),
            table_name: text(&row[3]),
            root_page: int(&row[4]) as u32,
            sql: match &row[5] {
                Val::Null => None,
                other => Some(text(other)),
            },
        })
        .collect()
}

#[test]
fn every_field_of_a_schema_is_read() {
    let dir = TempDir::new("schema-fields");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT UNIQUE);
         CREATE TABLE \"Order Lines\"(a, b);
         CREATE INDEX lines_a ON \"Order Lines\"(a);
         CREATE VIEW names AS SELECT name FROM users;
         CREATE TRIGGER trg AFTER INSERT ON users BEGIN DELETE FROM \"Order Lines\"; END;",
    )
    .unwrap();
    let mut pager = Pager::open(&db).unwrap();
    let entries = read_schema(&mut pager).unwrap();
    assert_eq!(entries, reference_schema(&db));
    let kinds: Vec<ObjectKind> = entries.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            ObjectKind::Table,
            ObjectKind::Index,
            ObjectKind::Table,
            ObjectKind::Index,
            ObjectKind::View,
            ObjectKind::Trigger
        ]
    );
    // The index that SQLite made for UNIQUE has no SQL text.
    assert_eq!(entries[1].name, "sqlite_autoindex_users_1");
    assert_eq!(entries[1].sql, None);
    assert_eq!(entries[1].table_name, "users");
    assert_eq!(entries[4].root_page, 0);
    assert_eq!(entries[5].root_page, 0);

    let users = find_table(&entries, "USERS").unwrap();
    assert_eq!(users.root_page, 2);
    assert_eq!(
        users.sql.as_deref(),
        Some("CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT UNIQUE)")
    );
    assert!(find_table(&entries, "order lines").is_some());
    // An index and a view are not tables.
    assert!(find_table(&entries, "lines_a").is_none());
    assert!(find_table(&entries, "names").is_none());
}

#[test]
fn an_empty_database_has_an_empty_schema() {
    let dir = TempDir::new("schema-empty");
    let db = dir.file("a.db");
    reference::exec(&db, "PRAGMA user_version = 1;").unwrap();
    let mut pager = Pager::open(&db).unwrap();
    assert_eq!(read_schema(&mut pager).unwrap(), Vec::new());
    // A table that was made and removed.
    reference::exec(&db, "CREATE TABLE t(a); DROP TABLE t;").unwrap();
    let mut pager = Pager::open(&db).unwrap();
    assert_eq!(read_schema(&mut pager).unwrap(), Vec::new());
}

#[test]
fn a_schema_of_more_than_one_page_is_read() {
    let dir = TempDir::new("schema-large");
    let db = dir.file("a.db");
    let mut sql = String::from("PRAGMA page_size = 512;\n");
    for i in 0..200 {
        sql.push_str(&format!(
            "CREATE TABLE table_{i}(id INTEGER PRIMARY KEY, a_long_column_name_{i} TEXT);\n"
        ));
    }
    reference::exec(&db, &sql).unwrap();
    let mut pager = Pager::open(&db).unwrap();
    let entries = read_schema(&mut pager).unwrap();
    assert_eq!(entries.len(), 200);
    assert_eq!(entries, reference_schema(&db));
    assert!(find_table(&entries, "TABLE_199").is_some());
}

#[test]
fn a_schema_in_utf16_is_read() {
    let dir = TempDir::new("schema-utf16");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA encoding = 'UTF-16le'; CREATE TABLE \"名前\"(a);",
    )
    .unwrap();
    let mut pager = Pager::open(&db).unwrap();
    let entries = read_schema(&mut pager).unwrap();
    assert_eq!(entries, reference_schema(&db));
    assert_eq!(entries[0].name, "名前");
}
