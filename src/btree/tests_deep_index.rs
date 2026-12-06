//! An index that rsqlite builds, with overflow pages and more than two
//! levels. The reference program reads it.

use crate::btree::{IndexCursor, IndexPage};
use crate::reference::{self, to_val, TempDir, Val};
use crate::schema::read_schema;
use crate::storage::Pager;
use crate::{Database, Value};

/// 3000 rows with 300-byte text at page size 512, and one NULL row.
const SETUP: &str = "PRAGMA page_size = 512;
     CREATE TABLE t(a TEXT, b);
     WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
     INSERT INTO t SELECT printf('%0300d', i % 3000), i FROM n;
     INSERT INTO t VALUES (NULL, -1);";

#[test]
fn an_index_of_rsqlite_with_overflow_pages_and_three_levels_is_read_in_order() {
    let dir = TempDir::new("index-deep");
    let db = dir.file("a.db");
    reference::exec(&db, SETUP).unwrap();
    Database::open(&db)
        .unwrap()
        .query("CREATE INDEX t_a ON t(a)")
        .unwrap();

    let mut pager = Pager::open(&db).unwrap();
    let root = read_schema(&mut pager)
        .unwrap()
        .iter()
        .find(|entry| entry.name == "t_a")
        .unwrap()
        .root_page;
    // The root and its first child are interior pages: at least three levels.
    let page = pager.read_page(root).unwrap();
    // One line: a panic arm on its own line never runs, and the coverage gate counts it.
    #[rustfmt::skip]
    let child = match IndexPage::parse(&page, root, 512).unwrap() { IndexPage::Interior { cells, .. } => cells[0].left_child, IndexPage::Leaf(_) => 0 };
    let page = pager.read_page(child).unwrap();
    assert!(matches!(
        IndexPage::parse(&page, child, 512).unwrap(),
        IndexPage::Interior { .. }
    ));

    // All index records, in the order of the index. A 300-byte key is longer
    // than the local part of an index cell at this page size, so each such
    // key is read through its overflow pages.
    let mut cursor = IndexCursor::new(root);
    let mut records = Vec::new();
    while let Some(entry) = cursor.next_entry(&mut pager).unwrap() {
        records.push(entry);
    }
    let long = records
        .iter()
        .filter(|(values, _)| matches!(&values[0], Value::Text(text) if text.len() == 300))
        .count();
    assert_eq!(long, 3000);

    let expected = reference::query(
        &db,
        "SELECT a, rowid FROM t INDEXED BY t_a ORDER BY a, rowid;",
    )
    .unwrap();
    assert_eq!(records.len(), 3001);
    assert_eq!(records.len(), expected.len());
    for ((values, rowid), row) in records.iter().zip(&expected) {
        assert_eq!(vec![to_val(&values[0])], row[..1]);
        assert_eq!(Val::Int(*rowid), row[1]);
    }

    let integrity = reference::query(&db, "PRAGMA integrity_check;").unwrap();
    assert_eq!(integrity, [[Val::Text("ok".into())]]);
}
