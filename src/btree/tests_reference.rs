//! The table B-tree reader, with files from the reference program.

use crate::btree::{
    compare_index_keys, delete_index_key, delete_row, insert_index_key, insert_row, IndexCursor,
    IndexPage, TableCursor, TablePage,
};
use crate::format::{decode_record, encode_record, TextEncoding};
use crate::reference::{self, to_val, TempDir, Val};
use crate::storage::Pager;
use crate::Value;
use std::cmp::Ordering;
use std::path::Path;

/// The root page of table `name`, from the reference program.
fn root_page(db: &Path, name: &str) -> u32 {
    let sql = format!("SELECT rootpage FROM sqlite_schema WHERE name = '{name}';");
    let rows = reference::query(db, &sql).unwrap();
    #[rustfmt::skip]
    let Val::Int(n) = rows[0][0] else { panic!("rootpage is {}", rows[0][0]) };
    n as u32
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
            #[rustfmt::skip]
            let Val::Int(rowid) = row[0] else { panic!("rowid is {}", row[0]) };
            (rowid, rest)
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
    let parsed = TablePage::parse(&page, root, 512).unwrap();
    #[rustfmt::skip]
    let TablePage::Interior { cells, .. } = &parsed else { panic!("the root is {parsed:?}") };
    let child = cells[0].left_child;
    let page = pager.read_page(child).unwrap();
    assert!(matches!(
        TablePage::parse(&page, child, 512).unwrap(),
        TablePage::Interior { .. }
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

#[test]
fn an_index_with_overflow_pages_and_three_levels_is_read_in_order() {
    let dir = TempDir::new("btree-index");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA page_size = 512;
         CREATE TABLE t(a TEXT, b);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 4000)
         INSERT INTO t SELECT printf('%0300d', i % 3000), i FROM n;
         INSERT INTO t VALUES (NULL, -1);
         CREATE INDEX t_a ON t(a);",
    )
    .unwrap();
    let root = root_page(&db, "t_a");

    // The root and its first child are interior pages: at least three levels.
    let mut pager = Pager::open(&db).unwrap();
    let page = pager.read_page(root).unwrap();
    let parsed = IndexPage::parse(&page, root, 512).unwrap();
    #[rustfmt::skip]
    let IndexPage::Interior { cells, .. } = &parsed else { panic!("the root is {parsed:?}") };
    let child = cells[0].left_child;
    let page = pager.read_page(child).unwrap();
    assert!(matches!(
        IndexPage::parse(&page, child, 512).unwrap(),
        IndexPage::Interior { .. }
    ));

    let mut cursor = IndexCursor::new(root);
    let mut raw = Vec::new();
    while let Some(entry) = cursor.next_entry(&mut pager).unwrap() {
        raw.push(entry);
    }

    // The values are 300 bytes long, so the entries come from overflow pages.
    let second = &raw[1].0[0];
    assert!(matches!(second, Value::Text(text) if text.len() == 300));

    let expected = reference::query(
        &db,
        "SELECT a, rowid FROM t INDEXED BY t_a ORDER BY a, rowid;",
    )
    .unwrap();
    assert_eq!(raw.len(), 4001);
    assert_eq!(raw.len(), expected.len());
    for ((values, rowid), row) in raw.iter().zip(&expected) {
        let values: Vec<Val> = values.iter().map(to_val).collect();
        assert_eq!(values, vec![row[0].clone()]);
        assert_eq!(Val::Int(*rowid), row[1]);
    }

    // The index key with the rowid is strictly increasing.
    let key = |(values, rowid): &(Vec<Value>, i64)| {
        let mut key = values.clone();
        key.push(Value::Integer(*rowid));
        key
    };
    for pair in raw.windows(2) {
        assert_eq!(
            compare_index_keys(&key(&pair[0]), &key(&pair[1]), &[]),
            Ordering::Less
        );
    }
}

#[test]
fn index_keys_that_rsqlite_inserts_pass_the_integrity_check_of_the_reference() {
    let dir = TempDir::new("btree-insert-index");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA page_size = 512;
         CREATE TABLE t(a, b);
         CREATE INDEX t_a ON t(a);",
    )
    .unwrap();
    let table = root_page(&db, "t");
    let index = root_page(&db, "t_a");

    // 3001 is prime, so the values `i * 7919 % 3001` are different for each `i`
    // from 1 to 3000.
    let mut pager = Pager::open(&db).unwrap();
    for i in 1..=3000i64 {
        let a = i * 7919 % 3001;
        let row = encode_record(&[Value::Integer(a), Value::Text(format!("{i:0200}"))]);
        assert!(insert_row(&mut pager, table, i, &row).unwrap());
        assert!(
            insert_index_key(&mut pager, index, &[Value::Integer(a), Value::Integer(i)]).unwrap()
        );
    }
    pager.commit().unwrap();

    let integrity = reference::query(&db, "PRAGMA integrity_check;").unwrap();
    assert_eq!(integrity, vec![vec![Val::Text("ok".into())]]);

    let mut pairs: Vec<(i64, i64)> = (1..=3000i64).map(|i| (i * 7919 % 3001, i)).collect();
    pairs.sort();
    let expected: Vec<Vec<Val>> = pairs
        .iter()
        .map(|(a, rowid)| vec![Val::Int(*a), Val::Int(*rowid)])
        .collect();
    let rows = reference::query(
        &db,
        "SELECT a, rowid FROM t INDEXED BY t_a ORDER BY a, rowid;",
    )
    .unwrap();
    assert_eq!(rows, expected);

    for (a, _) in pairs.iter().take(5) {
        let count =
            reference::query(&db, &format!("SELECT count(*) FROM t WHERE a = {a};")).unwrap();
        assert_eq!(count, vec![vec![Val::Int(1)]]);
    }
}

#[test]
fn index_keys_that_rsqlite_deletes_pass_the_integrity_check_of_the_reference() {
    let dir = TempDir::new("btree-delete-index");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA page_size = 512;
         CREATE TABLE t(a, b);
         CREATE INDEX t_a ON t(a);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
         INSERT INTO t(rowid, a, b) SELECT i, i * 7919 % 3001, printf('%0200d', i) FROM n;",
    )
    .unwrap();
    let table = root_page(&db, "t");
    let index = root_page(&db, "t_a");

    // 1237 is prime, so `step * 1237 % 3000` is a different value for each
    // `step` from 0 to 2999: every row from 1 to 3000 is visited once. The
    // rows with `i % 3 == 0` stay.
    let mut pager = Pager::open(&db).unwrap();
    for step in 0..3000i64 {
        let i = step * 1237 % 3000 + 1;
        if i % 3 != 0 {
            assert!(delete_row(&mut pager, table, i).unwrap(), "row {i}");
            assert!(
                delete_index_key(
                    &mut pager,
                    index,
                    &[Value::Integer(i * 7919 % 3001), Value::Integer(i)]
                )
                .unwrap(),
                "key {i}"
            );
        }
    }
    pager.commit().unwrap();

    let integrity = reference::query(&db, "PRAGMA integrity_check;").unwrap();
    assert_eq!(integrity, vec![vec![Val::Text("ok".into())]]);

    let mut pairs: Vec<(i64, i64)> = (1..=3000i64)
        .filter(|i| i % 3 == 0)
        .map(|i| (i * 7919 % 3001, i))
        .collect();
    pairs.sort();
    let expected: Vec<Vec<Val>> = pairs
        .iter()
        .map(|(a, rowid)| vec![Val::Int(*a), Val::Int(*rowid)])
        .collect();
    let rows = reference::query(
        &db,
        "SELECT a, rowid FROM t INDEXED BY t_a ORDER BY a, rowid;",
    )
    .unwrap();
    assert_eq!(rows, expected);
    let count = reference::query(&db, "SELECT count(*) FROM t;").unwrap();
    assert_eq!(count, vec![vec![Val::Int(1000)]]);
}
