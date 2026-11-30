//! Tests of the write-ahead log: the scan of its frames, and the pager that
//! reads its pages.

use super::file::{MemStorage, Storage};
use super::pager::Pager;
use super::wal::{checksum, WalIndex};
use crate::error::{Error, Result};
use crate::format::{Header, HEADER_SIZE};

const PAGE: u32 = 512;
/// The WAL header is 32 bytes, and a frame header is 24 bytes.
const WAL_HEADER: u64 = 32;
const FRAME: u64 = 24 + PAGE as u64;
/// The salts of the WAL header. A frame has the same salts when it is valid.
const SALTS: (u32, u32) = (7, 9);

/// A frame to write: page number, database size after commit (0 when the
/// frame is not a commit), page content and salts.
type Frame = (u32, u32, Vec<u8>, (u32, u32));

fn fill(byte: u8) -> Vec<u8> {
    vec![byte; PAGE as usize]
}

/// A commit frame, or a frame that is not one when `commit` is 0.
fn frame(page: u32, commit: u32, byte: u8) -> Frame {
    (page, commit, fill(byte), SALTS)
}

/// The offset of the content of frame `k` in the WAL file.
fn content_at(k: u64) -> u64 {
    WAL_HEADER + k * FRAME + 24
}

/// A WAL file that has `frames`. Each frame has the checksum that follows
/// from the frame before, so each one is valid unless a test changes it.
fn wal(big_endian: bool, frames: &[Frame]) -> Vec<u8> {
    let magic: u32 = if big_endian { 0x377f_0683 } else { 0x377f_0682 };
    let mut bytes = Vec::new();
    for word in [magic, 3_007_000, PAGE, 0, SALTS.0, SALTS.1] {
        bytes.extend(word.to_be_bytes());
    }
    let sum = checksum(big_endian, &bytes, (0, 0));
    bytes.extend(sum.0.to_be_bytes());
    bytes.extend(sum.1.to_be_bytes());
    let mut seed = sum;
    for (page, commit, content, salts) in frames {
        let mut head = Vec::new();
        for word in [*page, *commit, salts.0, salts.1] {
            head.extend(word.to_be_bytes());
        }
        let sum = checksum(big_endian, content, checksum(big_endian, &head[..8], seed));
        head.extend(sum.0.to_be_bytes());
        head.extend(sum.1.to_be_bytes());
        bytes.extend(head);
        bytes.extend(content);
        seed = sum;
    }
    bytes
}

fn scan(bytes: Vec<u8>) -> WalIndex {
    WalIndex::scan(&mut MemStorage::new(bytes), PAGE).unwrap()
}

#[test]
fn the_newest_frame_of_a_page_wins() {
    for big_endian in [false, true] {
        let index = scan(wal(
            big_endian,
            &[frame(2, 0, 1), frame(3, 0, 2), frame(2, 3, 3)],
        ));
        assert_eq!(index.page_offset(2), Some(content_at(2)));
        assert_eq!(index.page_offset(3), Some(content_at(1)));
        assert_eq!(index.page_offset(1), None);
        assert_eq!(index.db_size(), 3);
    }
}

#[test]
fn frames_after_the_last_commit_are_ignored() {
    let index = scan(wal(
        false,
        &[frame(2, 2, 1), frame(2, 0, 2), frame(3, 0, 3)],
    ));
    assert_eq!(index.page_offset(2), Some(content_at(0)));
    assert_eq!(index.page_offset(3), None);
    assert_eq!(index.db_size(), 2);
}

#[test]
fn a_bad_frame_checksum_stops_the_scan() {
    let mut bytes = wal(false, &[frame(2, 2, 1), frame(3, 3, 2), frame(4, 4, 3)]);
    bytes[content_at(1) as usize + 5] ^= 0xff;
    let index = scan(bytes);
    assert_eq!(index.page_offset(2), Some(content_at(0)));
    assert_eq!(index.page_offset(3), None);
    assert_eq!(index.page_offset(4), None);
    assert_eq!(index.db_size(), 2);
}

#[test]
fn a_salt_mismatch_stops_the_scan() {
    let index = scan(wal(
        false,
        &[frame(2, 2, 1), (3, 3, fill(2), (8, 9)), frame(4, 4, 3)],
    ));
    assert_eq!(index.page_offset(2), Some(content_at(0)));
    assert_eq!(index.page_offset(3), None);
    assert_eq!(index.page_offset(4), None);
    assert_eq!(index.db_size(), 2);
}

#[test]
fn a_wrong_header_gives_an_empty_index() {
    let good = wal(false, &[frame(2, 2, 1)]);
    let mut magic = good.clone();
    magic[..4].copy_from_slice(&0x377f_0684u32.to_be_bytes());
    let mut version = good.clone();
    version[4..8].copy_from_slice(&3_007_001u32.to_be_bytes());
    let mut header_sum = good.clone();
    header_sum[24] ^= 1;
    let short = good[..20].to_vec();
    let empty = Vec::new();
    for bytes in [magic, version, header_sum, short, empty] {
        let index = scan(bytes);
        assert_eq!(index.db_size(), 0);
        assert_eq!(index.page_offset(2), None);
    }
    // The file has page size 512, and the scan asks for 1024.
    let index = WalIndex::scan(&mut MemStorage::new(good), 1024).unwrap();
    assert_eq!(index.db_size(), 0);
    assert_eq!(index.page_offset(2), None);
}

#[test]
fn a_partial_frame_at_the_end_is_ignored() {
    let mut bytes = wal(false, &[frame(2, 2, 1)]);
    bytes.extend([0u8; 100]);
    let index = scan(bytes);
    assert_eq!(index.page_offset(2), Some(content_at(0)));
    assert_eq!(index.db_size(), 2);
}

#[test]
fn a_page_number_zero_stops_the_scan() {
    let index = scan(wal(false, &[frame(0, 1, 1)]));
    assert_eq!(index.db_size(), 0);
    assert_eq!(index.page_offset(0), None);
}

/// A storage whose reads fail.
struct Unreadable;

impl Storage for Unreadable {
    fn size(&mut self) -> Result<u64> {
        Ok(1000)
    }

    fn read_at(&mut self, _offset: u64, _buf: &mut [u8]) -> Result<()> {
        Err(Error::Io("the test cannot read".into()))
    }

    fn write_at(&mut self, _offset: u64, _bytes: &[u8]) -> Result<()> {
        Ok(())
    }

    fn set_size(&mut self, _size: u64) -> Result<()> {
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn a_read_error_is_an_error() {
    // The test double takes writes, and its reads fail.
    let mut storage = Unreadable;
    assert!(storage.write_at(0, &[]).is_ok());
    assert!(storage.set_size(0).is_ok());
    assert!(storage.sync().is_ok());
    assert!(WalIndex::scan(&mut storage, PAGE).is_err());
}

#[test]
fn a_page_of_a_wal_that_is_gone_is_corrupt() {
    let mut wal_file = MemStorage::new(wal(false, &[frame(2, 2, 9)]));
    let mut pager = Pager::with_wal(
        Box::new(MemStorage::new(database(3))),
        Box::new(MemStorage::default()),
        Box::new(wal_file.clone()),
    )
    .unwrap();
    // The WAL is cut short after the open: its page can no longer be read.
    wal_file.set_size(0).unwrap();
    let err = pager.read_page(2).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}

/// A database of `pages` pages of 512 bytes, as file bytes. Page n is filled
/// with the byte n, and the first page starts with the header.
fn database(pages: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for page in 1..=pages {
        bytes.extend(fill(page as u8));
    }
    bytes[..HEADER_SIZE].copy_from_slice(&Header::new(PAGE, pages).to_bytes());
    bytes
}

/// A pager on a database of `pages` pages and on the WAL `wal_bytes`.
fn pager(pages: u32, wal_bytes: Vec<u8>) -> Result<Pager> {
    Pager::with_wal(
        Box::new(MemStorage::new(database(pages))),
        Box::new(MemStorage::default()),
        Box::new(MemStorage::new(wal_bytes)),
    )
}

#[test]
fn the_pager_reads_a_page_from_the_wal() {
    let mut pager = pager(3, wal(false, &[frame(2, 0, 9), frame(3, 3, 8)])).unwrap();
    assert_eq!(pager.page_count(), 3);
    assert_eq!(pager.read_page(2).unwrap(), fill(9));
    assert_eq!(pager.read_page(3).unwrap(), fill(8));
    assert_eq!(
        pager.read_page(1).unwrap()[HEADER_SIZE..],
        fill(1)[HEADER_SIZE..]
    );
}

#[test]
fn the_pager_uses_the_size_of_the_wal() {
    let mut grown = pager(3, wal(false, &[frame(4, 4, 7)])).unwrap();
    assert_eq!(grown.page_count(), 4);
    assert_eq!(grown.read_page(4).unwrap(), fill(7));

    let mut shrunk = pager(3, wal(false, &[frame(2, 2, 9)])).unwrap();
    assert_eq!(shrunk.page_count(), 2);
    assert!(shrunk.read_page(3).is_err());
}

#[test]
fn the_pager_reads_the_header_from_page_1_of_the_wal() {
    let mut newer = Header::new(PAGE, 3);
    newer.schema_cookie = 7;
    assert_ne!(Header::new(PAGE, 3).schema_cookie, 7);
    let mut page1 = fill(1);
    page1[..HEADER_SIZE].copy_from_slice(&newer.to_bytes());
    let mut pager = pager(3, wal(false, &[(1, 3, page1.clone(), SALTS)])).unwrap();
    assert_eq!(pager.header().schema_cookie, 7);
    assert_eq!(pager.read_page(1).unwrap(), page1);
}

#[test]
fn the_wal_cannot_change_the_page_size() {
    let newer = Header::new(1024, 3);
    let mut page1 = fill(1);
    page1[..HEADER_SIZE].copy_from_slice(&newer.to_bytes());
    let err = pager(3, wal(false, &[(1, 3, page1, SALTS)])).err().unwrap();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}

#[test]
fn a_change_is_refused_while_the_wal_has_frames() {
    // The database file is empty, so the WAL is not read.
    let mut empty = Pager::with_wal(
        Box::new(MemStorage::default()),
        Box::new(MemStorage::default()),
        Box::new(MemStorage::new(wal(false, &[frame(2, 2, 1)]))),
    )
    .unwrap();
    let err = empty.write_page(1, fill(0)).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");

    // A rollback-journal database with a WAL that has frames: reads see the
    // WAL, and a change is refused.
    let mut pager = pager(3, wal(false, &[frame(2, 2, 9)])).unwrap();
    assert_eq!(pager.read_page(2).unwrap(), fill(9));
    let err = pager.write_page(2, fill(0)).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
    assert!(!pager.in_transaction());
}

#[test]
fn refresh_reads_the_wal_again() {
    let mut wal_file = MemStorage::default();
    let mut pager = Pager::with_wal(
        Box::new(MemStorage::new(database(3))),
        Box::new(MemStorage::default()),
        Box::new(wal_file.clone()),
    )
    .unwrap();
    assert_eq!(pager.read_page(2).unwrap(), fill(2));
    wal_file
        .write_at(0, &wal(false, &[frame(2, 2, 9)]))
        .unwrap();
    pager.refresh().unwrap();
    assert_eq!(pager.read_page(2).unwrap(), fill(9));
}
