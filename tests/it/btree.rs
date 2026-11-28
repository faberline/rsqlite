//! The table B-tree reader, with files from the reference program.

use crate::reference::{self, to_val, TempDir, Val};
use rsqlite::{decode_record, Pager, TableCursor, TextEncoding};
use std::path::Path;

/// The root page of table `name`, from the reference program.
fn root_page(db: &Path, name: &str) -> u32 {
    let sql = format!("SELECT rootpage FROM sqlite_schema WHERE name = '{name}';");
    match reference::query(db, &sql).unwrap()[0][0] {
        Val::Int(n) => n as u32,
        ref other => panic!("rootpage is {other}"),
    }
}

/// All rows of the B-tree with the root page `root`: rowid and values.
fn read_rows(db: &Path, root: u32) -> Vec<(i64, Vec<Val>)> {
    let mut pager = Pager::open(db).unwrap();
    let mut cursor = TableCursor::new(root);
    let mut rows = Vec::new();
    while let Some((rowid, payload)) = cursor.next_row(&mut pager).unwrap() {
        let values = decode_record(&payload, TextEncoding::Utf8).unwrap();
        rows.push((rowid, values.iter().map(to_val).collect()));
    }
    rows
}

/// The same rows from the reference program.
fn reference_rows(db: &Path, table: &str) -> Vec<(i64, Vec<Val>)> {
    let sql = format!("SELECT rowid, * FROM {table} ORDER BY rowid;");
    let rows = reference::query(db, &sql).unwrap();
    rows.into_iter()
        .map(|mut row| {
            let rest = row.split_off(1);
            match row[0] {
                Val::Int(rowid) => (rowid, rest),
                ref other => panic!("rowid is {other}"),
            }
        })
        .collect()
}

#[test]
fn a_table_in_one_leaf_page_is_read() {
    let dir = TempDir::new("btree-leaf");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a, b, c);
         INSERT INTO t VALUES (1, 'one', 1.5), (NULL, x'0102', -2), ('', 0, 1);",
    )
    .unwrap();
    let rows = read_rows(&db, root_page(&db, "t"));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows, reference_rows(&db, "t"));
}

#[test]
fn a_table_with_two_levels_of_interior_pages_is_read() {
    let dir = TempDir::new("btree-deep");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA page_size = 512;
         CREATE TABLE t(a, b);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
         INSERT INTO t SELECT i, printf('%0100d', i) FROM n;",
    )
    .unwrap();
    let root = root_page(&db, "t");
    // The root is interior, and its first child is interior too.
    let mut pager = Pager::open(&db).unwrap();
    let page = pager.read_page(root).unwrap();
    let child = match rsqlite::TablePage::parse(&page, root, 512).unwrap() {
        rsqlite::TablePage::Interior { cells, .. } => cells[0].left_child,
        other => panic!("the root is {other:?}"),
    };
    let page = pager.read_page(child).unwrap();
    assert!(matches!(
        rsqlite::TablePage::parse(&page, child, 512).unwrap(),
        rsqlite::TablePage::Interior { .. }
    ));

    let rows = read_rows(&db, root);
    assert_eq!(rows.len(), 20000);
    assert!(rows.windows(2).all(|pair| pair[0].0 < pair[1].0));
    assert_eq!(rows, reference_rows(&db, "t"));
}

#[test]
fn a_row_larger_than_one_page_is_read() {
    let dir = TempDir::new("btree-overflow");
    let db = dir.file("a.db");
    let blob: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
    let hex: String = blob.iter().map(|b| format!("{b:02x}")).collect();
    let text = "0123456789".repeat(5000);
    reference::exec(
        &db,
        &format!(
            "PRAGMA page_size = 1024;
             CREATE TABLE t(a, b);
             INSERT INTO t VALUES (1, 'small'), (x'{hex}', '{text}'), (3, 'small');"
        ),
    )
    .unwrap();
    let rows = read_rows(&db, root_page(&db, "t"));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].1, vec![Val::Blob(blob), Val::Text(text)]);
    assert_eq!(rows[2].1, vec![Val::Int(3), Val::Text("small".into())]);
}

#[test]
fn rows_with_each_payload_size_near_the_overflow_limit_are_read() {
    let dir = TempDir::new("btree-limit");
    let db = dir.file("a.db");
    // Page size 512: the largest local payload is 477 bytes.
    reference::exec(
        &db,
        "PRAGMA page_size = 512;
         CREATE TABLE t(a);
         WITH RECURSIVE n(i) AS (SELECT 440 UNION ALL SELECT i + 1 FROM n WHERE i < 1100)
         INSERT INTO t SELECT zeroblob(i) FROM n;",
    )
    .unwrap();
    let rows = read_rows(&db, root_page(&db, "t"));
    assert_eq!(rows.len(), 661);
    for (i, (_, values)) in rows.iter().enumerate() {
        assert_eq!(values, &vec![Val::Blob(vec![0u8; 440 + i])]);
    }
}

#[test]
fn the_tree_with_root_page_1_is_read() {
    let dir = TempDir::new("btree-page1");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE one(a); CREATE TABLE two(b, c);").unwrap();
    let rows = read_rows(&db, 1);
    assert_eq!(rows, reference_rows(&db, "sqlite_schema"));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].1[1], Val::Text("two".into()));
}
