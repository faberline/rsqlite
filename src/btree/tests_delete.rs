use super::delete::delete_row;
use super::insert::{insert_row, max_rowid};
use super::page::{local_payload_size, InteriorCell, LeafCell, TablePage};
use super::TableCursor;
use crate::error::Error;
use crate::format::Header;
use crate::storage::{MemStorage, Pager};

const SIZE: usize = 512;

/// A database with an empty page 1 and the pages `pages` after it.
fn pager(pages: Vec<TablePage>) -> Pager {
    let header = Header::new(SIZE as u32, pages.len() as u32 + 1);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    for (index, page) in pages.iter().enumerate() {
        bytes.extend(page.encode(index as u32 + 2, SIZE, SIZE).unwrap());
    }
    Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
}

fn rowids(pager: &mut Pager, root: u32) -> Vec<i64> {
    let mut cursor = TableCursor::new(root);
    let mut rowids = Vec::new();
    while let Some((rowid, _)) = cursor.next_row(pager).unwrap() {
        rowids.push(rowid);
    }
    rowids
}

/// A table of 600 rows on 3 levels. Each 50th row has overflow pages.
fn filled() -> Pager {
    let mut pager = pager(vec![TablePage::Leaf(Vec::new())]);
    for rowid in 1..=600i64 {
        let size = if rowid % 50 == 0 { 1500 } else { 40 };
        assert!(insert_row(&mut pager, 2, rowid, &vec![rowid as u8; size]).unwrap());
    }
    pager.commit().unwrap();
    pager
}

#[test]
fn rows_go_away_and_the_other_rows_stay() {
    let mut pager = filled();
    assert!(!delete_row(&mut pager, 2, 0).unwrap());
    assert!(!delete_row(&mut pager, 2, 601).unwrap());
    // Each third row, in an order that is not sorted.
    let mut want: Vec<i64> = (1..=600).collect();
    for step in 0..200i64 {
        let rowid = step * 77 % 200 * 3 + 1;
        assert!(delete_row(&mut pager, 2, rowid).unwrap(), "{rowid}");
        assert!(!delete_row(&mut pager, 2, rowid).unwrap(), "{rowid}");
        want.retain(|other| *other != rowid);
    }
    assert_eq!(rowids(&mut pager, 2), want);
    // The rows at the two ends: leaf pages become empty.
    for rowid in (1..=150).chain(400..=600) {
        let was_there = want.contains(&rowid);
        assert_eq!(delete_row(&mut pager, 2, rowid).unwrap(), was_there);
        want.retain(|other| *other != rowid);
    }
    assert_eq!(rowids(&mut pager, 2), want);
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), want.last().copied());
    pager.commit().unwrap();
    assert_eq!(rowids(&mut pager, 2), want);
    // A new row goes in after the removals.
    assert!(insert_row(&mut pager, 2, 1000, &[1; 30]).unwrap());
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), Some(1000));
}

#[test]
fn a_table_without_rows_gives_its_pages_back() {
    let mut pager = filled();
    let pages = pager.page_count();
    for rowid in 1..=600 {
        assert!(delete_row(&mut pager, 2, rowid).unwrap());
    }
    assert_eq!(rowids(&mut pager, 2), []);
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), None);
    // The root page stays, as a leaf page. All other pages are free.
    let root = pager.read_page(2).unwrap();
    assert_eq!(
        TablePage::parse(&root, 2, SIZE).unwrap(),
        TablePage::Leaf(Vec::new())
    );
    assert_eq!(pager.page_count(), pages);
    assert_eq!(pager.header().freelist_pages, pages - 2);
    // The table uses the free pages again.
    for rowid in 1..=300i64 {
        assert!(insert_row(&mut pager, 2, rowid, &[rowid as u8; 40]).unwrap());
    }
    assert_eq!(pager.page_count(), pages);
    assert_eq!(rowids(&mut pager, 2).len(), 300);
}

#[test]
fn a_cycle_of_pages_is_corrupt() {
    let cycle = TablePage::Interior {
        cells: vec![InteriorCell {
            left_child: 2,
            key: 5,
        }],
        right_child: 2,
    };
    let mut pager = pager(vec![cycle]);
    let result = delete_row(&mut pager, 2, 1);
    assert!(matches!(result, Err(Error::Corrupt(_))));
}

#[test]
fn a_payload_that_is_larger_than_the_database_is_corrupt() {
    let payload_size = 1 << 40;
    let cell = LeafCell {
        rowid: 1,
        payload_size,
        local: vec![0; local_payload_size(SIZE, payload_size)],
        overflow: 3,
    };
    let mut pager = pager(vec![TablePage::Leaf(vec![cell])]);
    let result = delete_row(&mut pager, 2, 1);
    assert!(matches!(result, Err(Error::Corrupt(_))));
}

#[test]
fn free_table_tree_frees_each_page() {
    use super::table_free::free_table_tree;

    let leaf = |rowid| {
        TablePage::Leaf(vec![LeafCell {
            rowid,
            payload_size: 1,
            local: vec![rowid as u8],
            overflow: 0,
        }])
    };
    let mut pager = pager(vec![
        TablePage::Interior {
            cells: vec![InteriorCell {
                left_child: 3,
                key: 1,
            }],
            right_child: 4,
        },
        leaf(1),
        leaf(2),
    ]);
    let before = pager.header().freelist_pages;
    free_table_tree(&mut pager, 2).unwrap();
    assert_eq!(pager.header().freelist_pages - before, 3);
}

#[test]
fn free_table_tree_stops_at_a_loop() {
    use super::table_free::free_table_tree;

    let mut pager = pager(vec![TablePage::Interior {
        cells: Vec::new(),
        right_child: 2,
    }]);
    let err = free_table_tree(&mut pager, 2).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}

#[test]
fn free_table_tree_frees_the_overflow_pages_of_a_cell() {
    use super::table_free::free_table_tree;

    // Page 2 holds one cell whose payload is on page 3 (a page of zeros, the
    // end of its chain).
    // The local part of a payload this big is the one that the page keeps;
    // the rest is on the overflow page.
    let local = local_payload_size(SIZE, SIZE);
    let cell = LeafCell {
        rowid: 1,
        payload_size: SIZE,
        local: vec![0; local],
        overflow: 3,
    };
    let header = Header::new(SIZE as u32, 3);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    bytes.extend(TablePage::Leaf(vec![cell]).encode(2, SIZE, SIZE).unwrap());
    bytes.extend(vec![0u8; SIZE]);
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap();
    free_table_tree(&mut pager, 2).unwrap();
    assert_eq!(pager.header().freelist_pages, 2);
}

#[test]
fn a_visit_past_the_pages_of_the_file_is_a_loop() {
    use super::table_free::count_visit;

    let mut visited = 0;
    assert!(count_visit(2, &mut visited, 2).is_ok());
    assert!(count_visit(2, &mut visited, 2).is_ok());
    let err = count_visit(2, &mut visited, 2).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}
