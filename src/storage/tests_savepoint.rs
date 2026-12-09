use super::file::MemStorage;
use super::pager::Pager;
use super::savepoint::OnError;
use crate::format::{Header, HEADER_SIZE};

#[test]
fn on_error_is_undo_by_default_and_taken_once() {
    let mut pager = open();
    assert_eq!(pager.take_on_error(), OnError::Undo);
    pager.set_on_error(OnError::Keep);
    assert_eq!(pager.take_on_error(), OnError::Keep);
    assert_eq!(pager.take_on_error(), OnError::Undo);
}

/// A pager on a database of 3 pages of 512 bytes. Page N has the byte N.
fn open() -> Pager {
    let header = Header::new(512, 3);
    let mut bytes = Vec::new();
    for page in 1..=3u8 {
        bytes.extend([page; 512]);
    }
    bytes[..HEADER_SIZE].copy_from_slice(&header.to_bytes());
    Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
}

#[test]
fn a_statement_that_is_dropped_changes_nothing_of_the_transaction() {
    let mut pager = open();
    // The transaction changes page 2 before the statement.
    pager.write_page(2, vec![20; 512]).unwrap();
    let cookie = pager.header().schema_cookie;

    pager.begin_statement().unwrap();
    pager.write_page(2, vec![21; 512]).unwrap();
    pager.write_page(2, vec![22; 512]).unwrap();
    pager.write_page(3, vec![30; 512]).unwrap();
    let new = pager.allocate_page().unwrap();
    pager.write_page(new, vec![40; 512]).unwrap();
    pager.free_page(3).unwrap();
    pager.change_schema_cookie().unwrap();
    pager.end_statement(false);

    assert!(pager.in_transaction());
    assert_eq!(pager.read_page(2).unwrap(), vec![20; 512]);
    assert_eq!(pager.read_page(3).unwrap(), vec![3; 512]);
    assert_eq!(pager.page_count(), 3);
    assert_eq!(pager.header().schema_cookie, cookie);
    assert_eq!(pager.header().freelist_pages, 0);
    // The end of a statement that did not start does nothing.
    pager.end_statement(false);
    pager.commit().unwrap();
    assert_eq!(pager.read_page(2).unwrap(), vec![20; 512]);
    assert_eq!(pager.read_page(3).unwrap(), vec![3; 512]);
}

#[test]
fn a_statement_that_is_kept_stays_until_the_rollback() {
    let mut pager = open();
    pager.begin_statement().unwrap();
    pager.write_page(2, vec![21; 512]).unwrap();
    pager.end_statement(true);
    assert_eq!(pager.read_page(2).unwrap(), vec![21; 512]);
    // A later statement that is dropped keeps the first statement.
    pager.begin_statement().unwrap();
    pager.write_page(2, vec![22; 512]).unwrap();
    pager.end_statement(false);
    assert_eq!(pager.read_page(2).unwrap(), vec![21; 512]);

    // A rollback in a statement ends the statement too.
    pager.begin_statement().unwrap();
    pager.write_page(3, vec![31; 512]).unwrap();
    pager.rollback();
    pager.end_statement(false);
    assert!(!pager.in_transaction());
    assert_eq!(pager.read_page(2).unwrap(), vec![2; 512]);
    assert_eq!(pager.read_page(3).unwrap(), vec![3; 512]);

    // And a commit in a statement.
    pager.begin_statement().unwrap();
    pager.write_page(3, vec![32; 512]).unwrap();
    pager.commit().unwrap();
    pager.end_statement(false);
    assert_eq!(pager.read_page(3).unwrap(), vec![32; 512]);
}
