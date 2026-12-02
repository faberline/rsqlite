use std::cmp::Ordering;

use super::index_cursor::{compare_index_keys, read_index_payload, IndexCursor};
use super::index_delete::delete_index_key;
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

/// A cell of an index page for `key`, with its whole payload in the page.
fn cell(key: &[Value], left_child: u32) -> IndexCell {
    let payload = encode_record(key);
    IndexCell {
        left_child,
        payload_size: payload.len(),
        local: payload,
        overflow: 0,
    }
}

/// A key whose cell is 88 bytes in a leaf: a text of 80 bytes and `a` twice.
/// Five of them fill a page, and a sixth does not fit.
fn wide(a: i64) -> Vec<Value> {
    vec![
        Value::Text("y".repeat(80)),
        Value::Integer(a),
        Value::Integer(a),
    ]
}

/// Delete `order` (indexes into the sorted keys of a filled tree) and check
/// the tree after each delete. At the end the tree is empty, and every page
/// but page 1 and the root is free.
fn empty_the_tree(order: &[usize]) {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    let all = fill(&mut pager, 1500);
    let mut want = all.clone();
    for index in order {
        let key = &all[*index];
        assert!(delete_index_key(&mut pager, 2, key).unwrap(), "{index}");
        want.retain(|other| other != key);
        assert!(!delete_index_key(&mut pager, 2, key).unwrap(), "{index}");
        assert_eq!(keys(&mut pager, 2), want, "after {index}");
    }
    assert!(want.is_empty());
    assert_eq!(parse(&mut pager, 2), IndexPage::Leaf(Vec::new()));
    assert_eq!(
        pager.header().freelist_pages,
        pager.page_count() - 2,
        "the free pages are all the pages of the tree and its overflow chains"
    );
}

#[test]
fn keys_go_out_in_a_random_order_and_the_cursor_reads_the_rest() {
    let order: Vec<usize> = (0..1500).map(|step| step * 347 % 1500).collect();
    empty_the_tree(&order);
}

#[test]
fn keys_go_out_in_ascending_order() {
    let order: Vec<usize> = (0..1500).collect();
    empty_the_tree(&order);
}

#[test]
fn keys_go_out_in_descending_order() {
    let order: Vec<usize> = (0..1500).rev().collect();
    empty_the_tree(&order);
}

#[test]
fn an_entry_that_is_not_in_the_tree_gives_false_and_changes_nothing() {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    let want = fill(&mut pager, 1500);
    let (pages, free) = (pager.page_count(), pager.header().freelist_pages);
    let mut other_rowid = want[0].clone();
    let last = other_rowid.len() - 1;
    other_rowid[last] = Value::Integer(99999);
    for key in [small(5000, 1), small(-1, 1), other_rowid] {
        assert!(!delete_index_key(&mut pager, 2, &key).unwrap(), "{key:?}");
    }
    assert_eq!(pager.page_count(), pages);
    assert_eq!(pager.header().freelist_pages, free);
    assert_eq!(keys(&mut pager, 2), want);
}

#[test]
fn an_interior_entry_is_replaced_by_the_last_entry_of_its_left_subtree() {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    let mut want = fill(&mut pager, 1500);
    let root = cells_of(parse(&mut pager, 2));
    let payload = read_index_payload(&mut pager, &root[0]).unwrap();
    let key = decode_record(&payload, TextEncoding::Utf8).unwrap();
    let at = want.iter().position(|other| *other == key).unwrap();
    assert!(at > 0);
    assert!(delete_index_key(&mut pager, 2, &key).unwrap());
    // The entry before the deleted one is now the cell of the root.
    let root = cells_of(parse(&mut pager, 2));
    let payload = read_index_payload(&mut pager, &root[0]).unwrap();
    assert_eq!(
        decode_record(&payload, TextEncoding::Utf8).unwrap(),
        want[at - 1]
    );
    want.remove(at);
    assert_eq!(keys(&mut pager, 2), want);
}

#[test]
fn a_merge_that_fits_keeps_the_right_sibling_page() {
    // The left leaf (page 3) becomes empty: its right sibling (page 4) takes
    // the separator, and the root has no cell, so it becomes the leaf.
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: vec![cell(&small(10, 1), 3)],
            right_child: 4,
        },
        IndexPage::Leaf(vec![cell(&small(5, 1), 0)]),
        IndexPage::Leaf(vec![cell(&small(15, 1), 0)]),
    ]);
    assert!(delete_index_key(&mut pager, 2, &small(5, 1)).unwrap());
    assert_eq!(keys(&mut pager, 2), [small(10, 1), small(15, 1)]);
    // Page 3 is freed by the merge, page 4 by the collapse of the root.
    assert_eq!(pager.header().freelist_pages, 2);
}

#[test]
fn a_merge_that_fits_with_an_empty_middle_child_keeps_the_right_sibling() {
    // Page 4 is the empty child in the middle, and it is the left page of the
    // merge. The right sibling (page 5) stays and takes the merged cells, so
    // the root keeps `right_child` 5, and the cell of page 4 goes.
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: vec![cell(&small(10, 1), 3), cell(&small(20, 1), 4)],
            right_child: 5,
        },
        IndexPage::Leaf(vec![cell(&small(5, 1), 0)]),
        IndexPage::Leaf(vec![cell(&small(15, 1), 0)]),
        IndexPage::Leaf(vec![cell(&small(30, 1), 0)]),
    ]);
    assert!(delete_index_key(&mut pager, 2, &small(15, 1)).unwrap());
    assert_eq!(
        keys(&mut pager, 2),
        [small(5, 1), small(10, 1), small(20, 1), small(30, 1)]
    );
    assert_eq!(
        parse(&mut pager, 2),
        IndexPage::Interior {
            cells: vec![cell(&small(10, 1), 3)],
            right_child: 5,
        }
    );
    assert_eq!(cells_of(parse(&mut pager, 5)).len(), 2);
    assert_eq!(pager.header().freelist_pages, 1);
}

#[test]
fn a_merge_that_fits_with_an_empty_right_child_keeps_the_left_sibling() {
    // Page 5 is the empty right_child. Its left sibling (page 4) stays and
    // takes the merged cells, so the root's `right_child` moves to page 4.
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: vec![cell(&small(10, 1), 3), cell(&small(20, 1), 4)],
            right_child: 5,
        },
        IndexPage::Leaf(vec![cell(&small(5, 1), 0)]),
        IndexPage::Leaf(vec![cell(&small(15, 1), 0)]),
        IndexPage::Leaf(vec![cell(&small(30, 1), 0)]),
    ]);
    assert!(delete_index_key(&mut pager, 2, &small(30, 1)).unwrap());
    assert_eq!(
        keys(&mut pager, 2),
        [small(5, 1), small(10, 1), small(15, 1), small(20, 1)]
    );
    assert_eq!(
        parse(&mut pager, 2),
        IndexPage::Interior {
            cells: vec![cell(&small(10, 1), 3)],
            right_child: 4,
        }
    );
    assert_eq!(cells_of(parse(&mut pager, 4)).len(), 2);
    assert_eq!(pager.header().freelist_pages, 1);
}

#[test]
fn a_merge_that_does_not_fit_in_one_page_divides_it_to_the_right() {
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: vec![cell(&wide(7), 3)],
            right_child: 4,
        },
        IndexPage::Leaf(vec![cell(&wide(6), 0)]),
        IndexPage::Leaf((8..=12).map(|a| cell(&wide(a), 0)).collect()),
    ]);
    assert!(delete_index_key(&mut pager, 2, &wide(6)).unwrap());
    assert_eq!(keys(&mut pager, 2), (7..=12).map(wide).collect::<Vec<_>>());
    assert_eq!(pager.header().freelist_pages, 0);
    let root = cells_of(parse(&mut pager, 2));
    assert_eq!(root.len(), 1);
    assert_eq!(root[0].left_child, 3);
    for number in [3, 4] {
        assert!(!cells_of(parse(&mut pager, number)).is_empty());
    }
}

#[test]
fn a_merge_that_does_not_fit_in_one_page_divides_it_to_the_left() {
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: vec![cell(&wide(12), 3)],
            right_child: 4,
        },
        IndexPage::Leaf((7..=11).map(|a| cell(&wide(a), 0)).collect()),
        IndexPage::Leaf(vec![cell(&wide(13), 0)]),
    ]);
    assert!(delete_index_key(&mut pager, 2, &wide(13)).unwrap());
    assert_eq!(keys(&mut pager, 2), (7..=12).map(wide).collect::<Vec<_>>());
    assert_eq!(pager.header().freelist_pages, 0);
    let root = cells_of(parse(&mut pager, 2));
    assert_eq!(root.len(), 1);
    assert_eq!(root[0].left_child, 3);
    for number in [3, 4] {
        assert!(!cells_of(parse(&mut pager, number)).is_empty());
    }
}

/// A key of two texts, the rowid last: `b` and `n`.
fn b(n: i64) -> Vec<Value> {
    vec![Value::Text("b".into()), Value::Integer(n)]
}

/// A key of a text of 80 `a` and the rowid `n`. Its cell is 90 bytes in an
/// interior page, so it does not fit where a `b` cell of 10 bytes was.
fn a80(n: i64) -> Vec<Value> {
    vec![Value::Text("a".repeat(80)), Value::Integer(n)]
}

#[test]
fn an_interior_page_that_is_full_is_divided_when_a_larger_cell_replaces_a_cell() {
    // Page 2 (root): one cell `c`, with the interior page 3 on its left.
    // Page 3 has 38 cells `b(2j+2)`, and its cell 0 is replaced by `a80(2)`
    // when `b(2)` is deleted. The replacement does not fit in page 3, which
    // is divided: its middle cell goes up to the root.
    let mut pages = vec![
        IndexPage::Interior {
            cells: vec![cell(&[Value::Text("c".into()), Value::Integer(1)], 3)],
            right_child: 4,
        },
        IndexPage::Interior {
            cells: (0..38).map(|j| cell(&b(2 * j + 2), 5 + j as u32)).collect(),
            right_child: 43,
        },
        IndexPage::Leaf(vec![cell(&[Value::Text("d".into()), Value::Integer(1)], 0)]),
        IndexPage::Leaf(vec![cell(&a80(0), 0), cell(&a80(1), 0), cell(&a80(2), 0)]),
    ];
    for j in 1..38 {
        pages.push(IndexPage::Leaf(vec![cell(&b(2 * j + 1), 0)]));
    }
    pages.push(IndexPage::Leaf(vec![cell(&b(79), 0)]));
    let mut pager = pager(pages);
    let mut want: Vec<Vec<Value>> = vec![a80(0), a80(1), a80(2)];
    want.extend((1..=38).map(|j| b(2 * j)));
    want.extend((1..38).map(|j| b(2 * j + 1)));
    want.push(b(79));
    want.push(vec![Value::Text("c".into()), Value::Integer(1)]);
    want.push(vec![Value::Text("d".into()), Value::Integer(1)]);
    want.sort_by(|x, y| compare_keys(x, y));
    assert_eq!(keys(&mut pager, 2), want);
    let pages_before = pager.page_count();

    assert!(delete_index_key(&mut pager, 2, &b(2)).unwrap());

    assert_eq!(pager.page_count(), pages_before + 1);
    assert_eq!(cells_of(parse(&mut pager, 2)).len(), 2);
    want.retain(|key| *key != b(2));
    assert_eq!(keys(&mut pager, 2), want);
}

#[test]
fn an_interior_right_child_that_is_full_is_divided_and_the_root_takes_the_middle() {
    // The same full page as above, but it is the right_child of the root.
    // Deleting `b(2)` divides it, so the root takes the middle cell as a
    // new cell after its one cell, and the new right part is its pointer.
    let mut pages = vec![
        IndexPage::Interior {
            cells: vec![cell(&[Value::Text("a".into()), Value::Integer(1)], 4)],
            right_child: 3,
        },
        IndexPage::Interior {
            cells: (0..38).map(|j| cell(&b(2 * j + 2), 5 + j as u32)).collect(),
            right_child: 43,
        },
        IndexPage::Leaf(vec![cell(&small(5, 1), 0)]),
        IndexPage::Leaf(vec![cell(&a80(0), 0), cell(&a80(1), 0), cell(&a80(2), 0)]),
    ];
    for j in 1..38 {
        pages.push(IndexPage::Leaf(vec![cell(&b(2 * j + 1), 0)]));
    }
    pages.push(IndexPage::Leaf(vec![cell(&b(79), 0)]));
    let mut pager = pager(pages);
    let mut want: Vec<Vec<Value>> = vec![
        small(5, 1),
        vec![Value::Text("a".into()), Value::Integer(1)],
    ];
    want.extend([a80(0), a80(1), a80(2)]);
    want.extend((1..=38).map(|j| b(2 * j)));
    want.extend((1..38).map(|j| b(2 * j + 1)));
    want.push(b(79));
    want.sort_by(|x, y| compare_keys(x, y));
    assert_eq!(keys(&mut pager, 2), want);
    let pages_before = pager.page_count();

    assert!(delete_index_key(&mut pager, 2, &b(2)).unwrap());

    assert_eq!(pager.page_count(), pages_before + 1);
    assert_eq!(cells_of(parse(&mut pager, 2)).len(), 2);
    want.retain(|key| *key != b(2));
    assert_eq!(keys(&mut pager, 2), want);
}

#[test]
fn a_cycle_of_index_pages_is_corrupt_for_a_key_that_is_not_in_it() {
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
    let result = delete_index_key(&mut pager, 2, &small(9, 9));
    assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
}

#[test]
fn a_cycle_of_index_pages_is_corrupt_below_an_entry() {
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
    let result = delete_index_key(&mut pager, 2, &small(5, 1));
    assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
}

#[test]
fn an_empty_leaf_below_an_entry_is_corrupt() {
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: vec![cell(&small(5, 1), 3)],
            right_child: 4,
        },
        IndexPage::Leaf(Vec::new()),
        IndexPage::Leaf(vec![cell(&small(9, 9), 0)]),
    ]);
    let result = delete_index_key(&mut pager, 2, &small(5, 1));
    assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
}

#[test]
fn an_interior_page_without_entries_is_corrupt() {
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: Vec::new(),
            right_child: 3,
        },
        IndexPage::Leaf(vec![cell(&small(5, 1), 0)]),
    ]);
    let result = delete_index_key(&mut pager, 2, &small(5, 1));
    assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
}

#[test]
fn an_interior_page_without_entries_below_a_replaced_entry_is_corrupt() {
    // The entry of the root is replaced by the last entry below page 3. That
    // page has no cell, and its only child is the leaf 5 that gives the entry.
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: vec![cell(&small(1, 1), 3)],
            right_child: 4,
        },
        IndexPage::Interior {
            cells: Vec::new(),
            right_child: 5,
        },
        IndexPage::Leaf(vec![cell(&small(9, 9), 0)]),
        IndexPage::Leaf(vec![cell(&small(0, 1), 0)]),
    ]);
    let result = delete_index_key(&mut pager, 2, &small(1, 1));
    assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
}

#[test]
fn two_pages_of_different_kinds_are_corrupt() {
    let mut pager = pager(vec![
        IndexPage::Interior {
            cells: vec![cell(&small(5, 1), 3)],
            right_child: 4,
        },
        IndexPage::Leaf(vec![cell(&small(1, 1), 0)]),
        IndexPage::Interior {
            cells: Vec::new(),
            right_child: 3,
        },
    ]);
    let result = delete_index_key(&mut pager, 2, &small(1, 1));
    assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
}

/// The pages of the tree at `root`: its tree pages and its overflow pages.
fn pages_of(pager: &mut Pager, root: u32) -> u32 {
    let mut count = 0;
    let mut pending = vec![root];
    while let Some(number) = pending.pop() {
        count += 1;
        let (cells, children) = match parse(pager, number) {
            IndexPage::Interior { cells, right_child } => {
                let mut children: Vec<u32> = cells.iter().map(|c| c.left_child).collect();
                children.push(right_child);
                (cells, children)
            }
            IndexPage::Leaf(cells) => (cells, Vec::new()),
        };
        pending.extend(children);
        for cell in &cells {
            if cell.overflow != 0 {
                let rest = cell.payload_size - cell.local.len();
                count += rest.div_ceil(SIZE - 4) as u32;
            }
        }
    }
    count
}

#[test]
fn free_index_tree_frees_every_page() {
    use super::index_free::free_index_tree;

    let mut pager = pager(Vec::new());
    let root = pager.allocate_page().unwrap();
    let empty = IndexPage::Leaf(Vec::new())
        .encode(root, SIZE, SIZE)
        .unwrap();
    pager.write_page(root, empty).unwrap();
    for n in 0..40 {
        assert!(insert_index_key(&mut pager, root, &big(n, n)).unwrap());
    }
    // The tree has interior pages and overflow pages.
    assert!(matches!(
        parse(&mut pager, root),
        IndexPage::Interior { .. }
    ));
    let expected = pages_of(&mut pager, root);
    let before = pager.header().freelist_pages;
    free_index_tree(&mut pager, root).unwrap();
    assert_eq!(pager.header().freelist_pages - before, expected);
}

/// The pages in use: the page count without the free pages.
fn in_use(pager: &Pager) -> u32 {
    pager.page_count() - pager.header().freelist_pages
}

/// The root (page 2) of a tree of `wide` keys: each leaf holds up to 5 keys.
/// `inner` is the list of the cells of the root, `last` its right child, and
/// `leaves` the leaves from page 3 on.
fn wide_tree(inner: &[(i64, u32)], last: u32, leaves: &[&[i64]]) -> Pager {
    let mut pages = vec![IndexPage::Interior {
        cells: inner
            .iter()
            .map(|(a, child)| cell(&wide(*a), *child))
            .collect(),
        right_child: last,
    }];
    for keys in leaves {
        pages.push(IndexPage::Leaf(
            keys.iter().map(|a| cell(&wide(*a), 0)).collect(),
        ));
    }
    pager(pages)
}

/// The keys of the leaf `number`, as the `a` values of `wide`.
fn leaf_keys(pager: &mut Pager, number: u32) -> Vec<Value> {
    cells_of(parse(pager, number))
        .iter()
        .map(|c| {
            let payload = read_index_payload(pager, c).unwrap();
            decode_record(&payload, TextEncoding::Utf8).unwrap()[1].clone()
        })
        .collect()
}

#[test]
fn a_big_delete_in_key_order_merges_index_pages() {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    for a in 1..=1500i64 {
        assert!(insert_index_key(&mut pager, 2, &wide(a)).unwrap());
    }
    pager.commit().unwrap();
    let before = in_use(&pager);
    for a in 1..=1500i64 {
        if a % 10 != 0 {
            assert!(delete_index_key(&mut pager, 2, &wide(a)).unwrap());
        }
    }
    let want: Vec<Vec<Value>> = (1..=150).map(|i| wide(i * 10)).collect();
    assert_eq!(keys(&mut pager, 2), want);
    assert!(
        in_use(&pager) * 7 < before,
        "{} of {before}",
        in_use(&pager)
    );
}

#[test]
fn a_big_delete_in_a_scattered_order_merges_index_pages() {
    let mut pager = pager(vec![IndexPage::Leaf(Vec::new())]);
    for step in 0..1500i64 {
        assert!(insert_index_key(&mut pager, 2, &wide(step * 7 % 1500 + 1)).unwrap());
    }
    pager.commit().unwrap();
    let before = in_use(&pager);
    for step in 0..1500i64 {
        let a = step * 11 % 1500 + 1;
        if a % 10 != 0 {
            assert!(delete_index_key(&mut pager, 2, &wide(a)).unwrap());
        }
    }
    let want: Vec<Vec<Value>> = (1..=150).map(|i| wide(i * 10)).collect();
    assert_eq!(keys(&mut pager, 2), want);
    assert!(
        in_use(&pager) * 7 < before,
        "{} of {before}",
        in_use(&pager)
    );
}

#[test]
fn a_small_leaf_merges_with_its_right_neighbour() {
    // Page 3 holds 1, 2; page 4 holds 4, 5; page 5 holds 7. The keys 3 and 6
    // are the cells of the root. `1` goes: page 3 is small (only `2` is left),
    // and 4 keys fit in a page, so page 3 takes the separator 3 and page 4.
    let mut pager = wide_tree(&[(3, 3), (6, 4)], 5, &[&[1, 2], &[4, 5], &[7]]);
    assert!(delete_index_key(&mut pager, 2, &wide(1)).unwrap());
    assert_eq!(
        leaf_keys(&mut pager, 3),
        [
            Value::Integer(2),
            Value::Integer(3),
            Value::Integer(4),
            Value::Integer(5)
        ]
    );
    let root = parse(&mut pager, 2);
    assert_eq!(cells_of(root.clone()).len(), 1);
    assert_eq!(cells_of(root.clone())[0].left_child, 3);
    assert!(matches!(root, IndexPage::Interior { right_child: 5, .. }));
    assert_eq!(pager.header().freelist_pages, 1);
    assert_eq!(keys(&mut pager, 2), [2, 3, 4, 5, 6, 7].map(wide));
}

#[test]
fn a_small_leaf_merges_with_its_left_neighbour_when_the_right_one_is_full() {
    // Page 3 holds 1; page 4 holds 3, 4; page 5 is full: 6 to 10. The keys 2
    // and 5 are the cells of the root. `4` goes: page 4 is small, its right
    // neighbour does not fit (7 keys), so it merges with page 3 (1, the
    // separator 2, and 3).
    let mut pager = wide_tree(&[(2, 3), (5, 4)], 5, &[&[1], &[3, 4], &[6, 7, 8, 9, 10]]);
    assert!(delete_index_key(&mut pager, 2, &wide(4)).unwrap());
    assert_eq!(
        leaf_keys(&mut pager, 3),
        [Value::Integer(1), Value::Integer(2), Value::Integer(3)]
    );
    assert_eq!(leaf_keys(&mut pager, 5).len(), 5);
    let root = parse(&mut pager, 2);
    assert_eq!(cells_of(root.clone()).len(), 1);
    assert_eq!(cells_of(root.clone())[0].left_child, 3);
    assert!(matches!(root, IndexPage::Interior { right_child: 5, .. }));
    assert_eq!(pager.header().freelist_pages, 1);
}

#[test]
fn the_last_child_merges_with_its_left_neighbour() {
    // Page 3 holds 1; page 4 holds 3; page 5 holds 5, 6. The keys 2 and 4 are
    // the cells of the root. Page 5 is the right child of the root, so only
    // its left pair is tried. `6` goes, and page 5 merges into page 4.
    let mut pager = wide_tree(&[(2, 3), (4, 4)], 5, &[&[1], &[3], &[5, 6]]);
    assert!(delete_index_key(&mut pager, 2, &wide(6)).unwrap());
    assert_eq!(
        leaf_keys(&mut pager, 4),
        [Value::Integer(3), Value::Integer(4), Value::Integer(5)]
    );
    let root = parse(&mut pager, 2);
    assert_eq!(cells_of(root.clone()).len(), 1);
    assert!(matches!(root, IndexPage::Interior { right_child: 4, .. }));
    assert_eq!(pager.header().freelist_pages, 1);
}

#[test]
fn a_small_leaf_with_no_neighbour_that_fits_stays() {
    // Pages 3 and 5 hold 5 keys each. The keys 6 and 9 are the cells of the
    // root. Page 4 is small after `8` goes, but no neighbour fits: nothing
    // merges.
    let mut pager = wide_tree(
        &[(6, 3), (9, 4)],
        5,
        &[&[1, 2, 3, 4, 5], &[7, 8], &[10, 11, 12, 13, 14]],
    );
    let before = (
        parse(&mut pager, 2),
        parse(&mut pager, 3),
        parse(&mut pager, 5),
    );
    assert!(delete_index_key(&mut pager, 2, &wide(8)).unwrap());
    assert_eq!(leaf_keys(&mut pager, 4), [Value::Integer(7)]);
    assert_eq!(
        (
            parse(&mut pager, 2),
            parse(&mut pager, 3),
            parse(&mut pager, 5)
        ),
        before
    );
    assert_eq!(pager.header().freelist_pages, 0);
}
