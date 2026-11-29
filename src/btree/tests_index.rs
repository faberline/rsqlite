use std::cmp::Ordering;

use super::index_cursor::{compare_index_keys, read_index_payload, IndexCursor};
use super::index_insert::insert_index_key;
use super::index_page::{IndexCell, IndexPage};
use super::page::TablePage;
use crate::error::Error;
use crate::format::{decode_record, encode_record, Header, TextEncoding};
use crate::storage::{MemStorage, Pager};
use crate::value::Value;

const SIZE: usize = 512;

/// A database with an empty table page 1 and the index pages `pages` after
/// it. The first of them is page 2.
fn pager(pages: Vec<IndexPage>) -> Pager {
    let header = Header::new(SIZE as u32, pages.len() as u32 + 1);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    for (index, page) in pages.iter().enumerate() {
        bytes.extend(page.encode(index as u32 + 2, SIZE, SIZE).unwrap());
    }
    Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
}

fn parse(pager: &mut Pager, number: u32) -> IndexPage {
    let bytes = pager.read_page(number).unwrap();
    IndexPage::parse(&bytes, number, SIZE).unwrap()
}

/// The cells of a page of either kind.
fn cells_of(page: IndexPage) -> Vec<IndexCell> {
    match page {
        IndexPage::Interior { cells, .. } => cells,
        IndexPage::Leaf(cells) => cells,
    }
}

/// A key with two values: `a` and the rowid. Its payload fits in a page.
fn small(a: i64, rowid: i64) -> Vec<Value> {
    vec![Value::Integer(a), Value::Integer(rowid)]
}

/// A key with a text of 600 bytes before `a`. Its payload has overflow pages.
fn big(a: i64, rowid: i64) -> Vec<Value> {
    vec![
        Value::Text("x".repeat(600)),
        Value::Integer(a),
        Value::Integer(rowid),
    ]
}

/// The order of the tree: the values, then a shorter key first.
fn compare_keys(stored: &[Value], key: &[Value]) -> Ordering {
    compare_index_keys(stored, key, &[]).then(stored.len().cmp(&key.len()))
}

/// Every entry of the index in key order. Each key has the rowid last.
fn keys(pager: &mut Pager, root: u32) -> Vec<Vec<Value>> {
    let mut cursor = IndexCursor::new(root);
    let mut keys = Vec::new();
    while let Some((mut values, rowid)) = cursor.next_entry(pager).unwrap() {
        values.push(Value::Integer(rowid));
        keys.push(values);
    }
    keys
}

/// Insert a key into the list of `want`, at its place in the order.
fn place(want: &mut Vec<Vec<Value>>, key: Vec<Value>) {
    let at = want.partition_point(|stored| compare_keys(stored, &key) == Ordering::Less);
    want.insert(at, key);
}

/// Insert `count` keys in an order that is not sorted. Every 40th key has an
/// overflow payload. Returns the keys in order.
fn fill(pager: &mut Pager, count: i64) -> Vec<Vec<Value>> {
    let mut want = Vec::new();
    for step in 1..=count {
        let a = step * 211 % 1511;
        let key = if step % 40 == 0 {
            big(a, step)
        } else {
            small(a, step)
        };
        assert!(insert_index_key(pager, 2, &key).unwrap());
        place(&mut want, key);
    }
    want
}

#[test]
fn keys_go_in_in_any_order_and_the_cursor_reads_them_in_order() {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    let mut want = Vec::new();
    for step in 1..=1500i64 {
        let a = step * 211 % 1511;
        let key = if step % 40 == 0 {
            big(a, step)
        } else {
            small(a, step)
        };
        assert!(insert_index_key(&mut pager, 2, &key).unwrap());
        place(&mut want, key);
        assert_eq!(keys(&mut pager, 2), want, "after step {step}");
    }
    // The root keeps its page number, and it is interior now.
    assert!(matches!(parse(&mut pager, 2), IndexPage::Interior { .. }));
}

#[test]
fn an_entry_that_is_in_the_tree_gives_false_and_changes_nothing() {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    let want = fill(&mut pager, 1500);
    let pages = pager.page_count();
    for key in &want[..10] {
        assert!(!insert_index_key(&mut pager, 2, key).unwrap());
    }
    assert_eq!(pager.page_count(), pages);
    assert_eq!(keys(&mut pager, 2), want);
}

#[test]
fn an_interior_entry_that_is_in_the_tree_gives_false() {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    fill(&mut pager, 1500);
    assert!(matches!(parse(&mut pager, 2), IndexPage::Interior { .. }));
    let cells = cells_of(parse(&mut pager, 2));
    let payload = read_index_payload(&mut pager, &cells[0]).unwrap();
    let key = decode_record(&payload, TextEncoding::Utf8).unwrap();
    assert!(!insert_index_key(&mut pager, 2, &key).unwrap());
}

#[test]
fn the_cells_of_a_leaf_are_its_cells() {
    assert!(cells_of(IndexPage::Leaf(Vec::new())).is_empty());
}

#[test]
fn values_of_each_type_are_ordered_like_the_reference() {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    let keys_in = [
        vec![Value::Blob(vec![1]), Value::Integer(5)],
        vec![Value::Text("a".into()), Value::Integer(4)],
        vec![Value::Integer(5), Value::Integer(2)],
        vec![Value::Real(2.5), Value::Integer(3)],
        vec![Value::Null, Value::Integer(1)],
    ];
    for key in keys_in.iter().rev() {
        assert!(insert_index_key(&mut pager, 2, key).unwrap());
    }
    assert_eq!(
        keys(&mut pager, 2),
        [
            vec![Value::Null, Value::Integer(1)],
            vec![Value::Real(2.5), Value::Integer(3)],
            vec![Value::Integer(5), Value::Integer(2)],
            vec![Value::Text("a".into()), Value::Integer(4)],
            vec![Value::Blob(vec![1]), Value::Integer(5)],
        ]
    );
}

#[test]
fn a_cycle_of_index_pages_is_corrupt() {
    let key = encode_record(&[Value::Integer(5), Value::Integer(1)]);
    let cycle = IndexPage::Interior {
        cells: vec![IndexCell {
            left_child: 2,
            payload_size: key.len(),
            local: key,
            overflow: 0,
        }],
        right_child: 2,
    };
    let mut pager = pager(vec![cycle]);
    let result = insert_index_key(&mut pager, 2, &small(9, 9));
    assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
}
