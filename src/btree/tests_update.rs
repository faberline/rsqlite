use super::insert::{insert_row, max_rowid};
use super::page::{local_payload_size, InteriorCell, LeafCell, TablePage};
use super::update::replace_payload;
use super::TableCursor;
use crate::error::Error;
use crate::format::Header;
use crate::storage::{MemStorage, Pager};

const SIZE: usize = 512;

/// A database with an empty page 1 and an empty table on page 2.
fn pager() -> Pager {
    let header = Header::new(SIZE as u32, 2);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    bytes.extend(TablePage::Leaf(Vec::new()).encode(2, SIZE, SIZE).unwrap());
    Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
}

/// The payload of the row `rowid` at the start: `size` bytes of its rowid.
fn payload(rowid: i64, size: usize) -> Vec<u8> {
    vec![rowid as u8; size]
}

/// A table of 600 rows of 40 bytes, in more than one level. The rows come in
/// an order that leaves room in the leaves.
fn filled() -> Pager {
    let mut pager = pager();
    for step in 1..=600i64 {
        let rowid = step * 211 % 601;
        assert!(insert_row(&mut pager, 2, rowid, &payload(rowid, 40)).unwrap());
    }
    pager.commit().unwrap();
    pager
}

fn rows(pager: &mut Pager) -> Vec<(i64, Vec<u8>)> {
    let mut cursor = TableCursor::new(2);
    let mut rows = Vec::new();
    while let Some(row) = cursor.next_row(pager).unwrap() {
        rows.push(row);
    }
    rows
}

#[test]
fn a_row_gets_a_new_payload_in_its_leaf() {
    let mut pager = filled();
    let mut want = rows(&mut pager);
    let pages = pager.page_count();
    // The same size, a smaller size and a larger size that fits.
    for (rowid, size) in [(300, 40), (1, 3), (600, 0), (299, 60), (301, 45)] {
        let before = pager.pages_read();
        assert!(replace_payload(&mut pager, 2, rowid, &payload(7, size)).unwrap());
        // One page for each level of the tree, and not more.
        assert!(pager.pages_read() - before <= 4, "{rowid}");
        want[rowid as usize - 1].1 = payload(7, size);
        assert_eq!(rows(&mut pager), want);
    }
    assert_eq!(pager.page_count(), pages);
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), Some(600));
    pager.commit().unwrap();
    assert_eq!(rows(&mut pager), want);
}

/// Also the last row of each leaf: its rowid is the key in the parent.
#[test]
fn each_row_of_the_table_is_found() {
    let mut pager = filled();
    for rowid in 1..=600 {
        let new = payload(rowid + 1, 40);
        assert!(
            replace_payload(&mut pager, 2, rowid, &new).unwrap(),
            "{rowid}"
        );
    }
    let want: Vec<_> = (1..=600).map(|r| (r, payload(r + 1, 40))).collect();
    assert_eq!(rows(&mut pager), want);
}

#[test]
fn a_row_that_is_not_there_or_does_not_fit_changes_nothing() {
    let mut pager = filled();
    let want = rows(&mut pager);
    let pages = pager.page_count();
    assert!(!replace_payload(&mut pager, 2, 601, &[1]).unwrap());
    assert!(!replace_payload(&mut pager, 2, 0, &[1]).unwrap());
    // A leaf has about 11 rows of 45 bytes: a payload of 400 bytes does not fit.
    assert!(!replace_payload(&mut pager, 2, 300, &payload(1, 400)).unwrap());
    assert_eq!(rows(&mut pager), want);
    assert_eq!(pager.page_count(), pages);
    assert_eq!(pager.header().freelist_pages, 0);
}

#[test]
fn the_overflow_pages_are_freed_and_made_again() {
    let mut pager = pager();
    for rowid in 1..=3i64 {
        assert!(insert_row(&mut pager, 2, rowid, &payload(rowid, 20)).unwrap());
    }
    // A payload of 1,500 bytes has overflow pages.
    let big = payload(9, 1500);
    assert!(replace_payload(&mut pager, 2, 2, &big).unwrap());
    let used = pager.page_count();
    assert_eq!(rows(&mut pager)[1], (2, big.clone()));
    // A smaller payload frees the pages that it does not need.
    let middle = payload(8, 700);
    assert!(replace_payload(&mut pager, 2, 2, &middle).unwrap());
    assert_eq!(rows(&mut pager)[1], (2, middle));
    assert!(pager.header().freelist_pages > 0);
    // A payload without overflow frees all of them.
    assert!(replace_payload(&mut pager, 2, 2, &[5, 5]).unwrap());
    let free = pager.header().freelist_pages;
    assert_eq!(free, used - 2);
    // A large payload takes the free pages again.
    assert!(replace_payload(&mut pager, 2, 2, &big).unwrap());
    assert_eq!(rows(&mut pager)[1], (2, big));
    assert_eq!(pager.page_count(), used);
    assert_eq!(pager.header().freelist_pages, 0);
    assert_eq!(rows(&mut pager)[0], (1, payload(1, 20)));
    assert_eq!(rows(&mut pager)[2], (3, payload(3, 20)));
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
    let header = Header::new(SIZE as u32, 2);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    bytes.extend(cycle.encode(2, SIZE, SIZE).unwrap());
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap();
    let result = replace_payload(&mut pager, 2, 1, &[1]);
    assert!(matches!(result, Err(Error::Corrupt(_))));
}

#[test]
fn an_old_payload_that_is_larger_than_the_database_is_corrupt() {
    let payload_size = 1 << 40;
    let cell = LeafCell {
        rowid: 1,
        payload_size,
        local: vec![0; local_payload_size(SIZE, payload_size)],
        overflow: 3,
    };
    let header = Header::new(SIZE as u32, 2);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    bytes.extend(TablePage::Leaf(vec![cell]).encode(2, SIZE, SIZE).unwrap());
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap();
    let result = replace_payload(&mut pager, 2, 1, &[1]);
    assert!(matches!(result, Err(Error::Corrupt(_))));
}
