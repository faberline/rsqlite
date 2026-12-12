use super::insert::{insert_new_row, insert_row, max_rowid, next_rowid};
use super::page::{InteriorCell, TablePage};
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

fn rows(pager: &mut Pager, root: u32) -> Vec<(i64, usize)> {
    let mut cursor = TableCursor::new(root);
    let mut rows = Vec::new();
    while let Some((rowid, payload)) = cursor.next_row(pager).unwrap() {
        assert!(payload.iter().all(|byte| *byte == rowid as u8));
        rows.push((rowid, payload.len()));
    }
    rows
}

fn parse(pager: &mut Pager, number: u32) -> TablePage {
    let bytes = pager.read_page(number).unwrap();
    TablePage::parse(&bytes, number, SIZE).unwrap()
}

#[test]
fn rows_go_in_at_each_place_and_pages_split() {
    let mut pager = pager(vec![TablePage::Leaf(Vec::new())]);
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), None);
    // The rowids come in an order that is not sorted. Some rows are larger
    // than a page.
    let mut want = Vec::new();
    for step in 0..600i64 {
        let rowid = step * 211 % 601;
        let size = match step % 50 {
            0 => 1500,
            _ => (step % 90) as usize,
        };
        let payload = vec![rowid as u8; size];
        assert!(insert_row(&mut pager, 2, rowid, &payload).unwrap());
        want.push((rowid, size));
    }
    want.sort();
    assert_eq!(rows(&mut pager, 2), want);
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), Some(600));
    // The root is an interior page now, and it has the same page number.
    assert!(matches!(parse(&mut pager, 2), TablePage::Interior { .. }));

    // A rowid that is in the table changes nothing.
    let pages = pager.page_count();
    assert!(!insert_row(&mut pager, 2, 211, &[1, 2, 3]).unwrap());
    assert_eq!(pager.page_count(), pages);
    assert_eq!(rows(&mut pager, 2), want);
    pager.commit().unwrap();
    assert_eq!(rows(&mut pager, 2), want);
}

#[test]
fn rows_in_rowid_order_fill_the_pages() {
    let mut pager = pager(vec![TablePage::Leaf(Vec::new())]);
    for rowid in 1..=2000i64 {
        assert!(insert_row(&mut pager, 2, rowid, &[rowid as u8; 20]).unwrap());
    }
    assert_eq!(rows(&mut pager, 2).len(), 2000);
    // A row uses 25 bytes of a page of 512 bytes. Full pages hold 20 rows.
    assert!(pager.page_count() < 2000 / 20 + 10);
}

#[test]
fn page_1_is_a_root_that_keeps_its_number() {
    // One row that fits in a page, and not in page 1 after the header.
    let mut pager = pager(Vec::new());
    assert!(insert_row(&mut pager, 1, 7, &[7; 450]).unwrap());
    assert_eq!(rows(&mut pager, 1), [(7, 450)]);
    let root = TablePage::Interior {
        cells: Vec::new(),
        right_child: 2,
    };
    assert_eq!(parse(&mut pager, 1), root);

    // Small rows that do not fit in page 1 go to two pages.
    let mut pager = self::pager(Vec::new());
    for rowid in 1..=30i64 {
        assert!(insert_row(&mut pager, 1, rowid, &[rowid as u8; 12]).unwrap());
    }
    assert_eq!(rows(&mut pager, 1).len(), 30);
    assert_eq!(pager.page_count(), 3);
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
    assert!(matches!(max_rowid(&mut pager, 2), Err(Error::Corrupt(_))));
    for rowid in [1, 9] {
        let result = insert_row(&mut pager, 2, rowid, &[1]);
        assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
    }
}

#[test]
fn a_new_row_with_a_rowid_that_the_table_has_is_corrupt() {
    // Fault of the fuzz target `open`: a caller that found no row of a rowid
    // in a damaged table could not insert it, and the insert hit an
    // assertion (a panic) or dropped the row without a word.
    let mut pager = pager(vec![TablePage::Leaf(Vec::new())]);
    insert_new_row(&mut pager, 2, 7, &[7; 3]).unwrap();
    let err = insert_new_row(&mut pager, 2, 7, &[7; 3]).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
    assert_eq!(rows(&mut pager, 2), vec![(7, 3)]);
}

#[test]
fn the_next_rowid_after_the_largest_integer_is_corrupt() {
    // A damaged schema table can have this rowid: one more is an overflow.
    let mut pager = pager(vec![TablePage::Leaf(Vec::new())]);
    assert_eq!(next_rowid(&mut pager, 2).unwrap(), 1);
    insert_new_row(&mut pager, 2, 7, &[7; 3]).unwrap();
    assert_eq!(next_rowid(&mut pager, 2).unwrap(), 8);
    insert_new_row(&mut pager, 2, i64::MAX, &[7; 3]).unwrap();
    let err = next_rowid(&mut pager, 2).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}
