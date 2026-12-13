//! Tests of the write-ahead log: the scan of its frames, and the pager that
//! reads its pages.

use super::file::{MemStorage, Storage};
use super::pager::Pager;
use super::wal::{append_commit, checkpoint, checksum, WalIndex};
use super::wal_shared::CheckpointMode;
use crate::error::{Error, Result};
use crate::format::{Header, HEADER_SIZE};

pub(super) const PAGE: u32 = 512;
/// The WAL header is 32 bytes, and a frame header is 24 bytes.
const WAL_HEADER: u64 = 32;
const FRAME: u64 = 24 + PAGE as u64;
/// The salts of the WAL header. A frame has the same salts when it is valid.
const SALTS: (u32, u32) = (7, 9);

/// A frame to write: page number, database size after commit (0 when the
/// frame is not a commit), page content and salts.
pub(super) type Frame = (u32, u32, Vec<u8>, (u32, u32));

pub(super) fn fill(byte: u8) -> Vec<u8> {
    vec![byte; PAGE as usize]
}

/// A commit frame, or a frame that is not one when `commit` is 0.
pub(super) fn frame(page: u32, commit: u32, byte: u8) -> Frame {
    (page, commit, fill(byte), SALTS)
}

/// The offset of the content of frame `k` in the WAL file.
fn content_at(k: u64) -> u64 {
    WAL_HEADER + k * FRAME + 24
}

/// A WAL file that has `frames`. Each frame has the checksum that follows
/// from the frame before, so each one is valid unless a test changes it.
pub(super) fn wal(big_endian: bool, frames: &[Frame]) -> Vec<u8> {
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

impl Pager {
    /// Copy all frames to the database file and make the WAL empty. The
    /// result is the number of frames that the WAL had, or [`Error::Busy`]
    /// when another connection stops a part of the work.
    pub(super) fn checkpoint_all(&mut self) -> Result<Option<u32>> {
        let mut frames = None;
        for mode in [CheckpointMode::Full, CheckpointMode::Truncate] {
            let Some(result) = self.checkpoint(mode)? else {
                return Ok(None);
            };
            if result.busy {
                return Err(Error::Busy("database is locked".into()));
            }
            frames = frames.or(result.frames.map(|(log, _)| log));
        }
        Ok(frames)
    }
}

/// The error of a checkpoint in a transaction that is in use.
pub(super) fn is_locked_table<T>(result: &Result<T>) -> bool {
    matches!(result, Err(Error::Sql(m)) if m == "database table is locked")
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

/// A storage whose writes fail. Its other operations work on its bytes.
struct FailingWrites(MemStorage);

impl Storage for FailingWrites {
    fn size(&mut self) -> Result<u64> {
        self.0.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.0.read_at(offset, buf)
    }

    fn write_at(&mut self, _offset: u64, _bytes: &[u8]) -> Result<()> {
        Err(Error::Io("disk full".into()))
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        self.0.set_size(size)
    }

    fn sync(&mut self) -> Result<()> {
        self.0.sync()
    }
}

/// A database of `pages` pages in WAL mode: bytes 18 and 19 of the header are 2.
pub(super) fn wal_database(pages: u32) -> Vec<u8> {
    let mut bytes = database(pages);
    let mut header = Header::new(PAGE, pages);
    (header.write_version, header.read_version) = (2, 2);
    bytes[..HEADER_SIZE].copy_from_slice(&header.to_bytes());
    bytes
}

/// A pager in WAL mode on a database of `pages` pages and an empty WAL. The
/// storages it returns share their bytes with the storages of the pager.
fn wal_pager(pages: u32) -> (Pager, MemStorage, MemStorage) {
    let db = MemStorage::new(wal_database(pages));
    let wal_file = MemStorage::default();
    let pager = Pager::with_wal(
        Box::new(db.clone()),
        Box::new(MemStorage::default()),
        Box::new(wal_file.clone()),
    )
    .unwrap();
    (pager, db, wal_file)
}

/// A new pager on the same two storages: it reads them as they are now.
fn reopen(db: &MemStorage, wal_file: &MemStorage) -> Pager {
    Pager::with_wal(
        Box::new(db.clone()),
        Box::new(MemStorage::default()),
        Box::new(wal_file.clone()),
    )
    .unwrap()
}

#[test]
fn append_commit_writes_a_header_and_frames() {
    let mut file = MemStorage::default();
    let pages = [(2, fill(5)), (3, fill(6))];
    append_commit(&mut file, &WalIndex::empty(), PAGE, &pages, 3, 11).unwrap();
    let bytes = file.bytes();
    assert_eq!(bytes.len() as u64, WAL_HEADER + 2 * FRAME);
    let word = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!(
        [word(0), word(4), word(8), word(12), word(16)],
        [0x377f_0682, 3_007_000, PAGE, 0, 11]
    );
    let index = scan(bytes);
    assert_eq!(index.page_offset(2), Some(content_at(0)));
    assert_eq!(index.page_offset(3), Some(content_at(1)));
    assert_eq!(index.page_offset(4), None);
    assert_eq!(index.db_size(), 3);
    assert_eq!(
        file.bytes()[content_at(1) as usize..][..PAGE as usize],
        fill(6)
    );
}

#[test]
fn a_second_commit_appends_after_the_first() {
    let mut file = MemStorage::default();
    append_commit(
        &mut file,
        &WalIndex::empty(),
        PAGE,
        &[(2, fill(5)), (3, fill(6))],
        3,
        11,
    )
    .unwrap();
    let before = file.bytes();
    let index = scan(before.clone());
    append_commit(&mut file, &index, PAGE, &[(2, fill(9))], 4, 99).unwrap();
    let after = file.bytes();
    assert_eq!(after.len() as u64, WAL_HEADER + 3 * FRAME);
    assert_eq!(after[16..24], before[16..24]);
    assert_eq!(
        after[..(WAL_HEADER + FRAME) as usize],
        before[..(WAL_HEADER + FRAME) as usize]
    );
    let index = scan(after);
    assert_eq!(index.page_offset(2), Some(content_at(2)));
    assert_eq!(index.page_offset(3), Some(content_at(1)));
    assert_eq!(index.db_size(), 4);
}

#[test]
fn a_commit_cut_in_the_middle_is_ignored() {
    let mut file = MemStorage::default();
    append_commit(
        &mut file,
        &WalIndex::empty(),
        PAGE,
        &[(2, fill(5)), (3, fill(6))],
        3,
        11,
    )
    .unwrap();
    let index = scan(file.bytes());
    append_commit(&mut file, &index, PAGE, &[(2, fill(9))], 4, 99).unwrap();
    let len = file.bytes().len() as u64;
    file.set_size(len - 10).unwrap();
    let index = scan(file.bytes());
    assert_eq!(index.page_offset(2), Some(content_at(0)));
    assert_eq!(index.page_offset(3), Some(content_at(1)));
    assert_eq!(index.db_size(), 3);
}

#[test]
fn a_commit_overwrites_frames_that_were_never_committed() {
    let mut file = MemStorage::new(wal(false, &[frame(2, 2, 1), frame(3, 0, 2)]));
    let index = scan(file.bytes());
    append_commit(&mut file, &index, PAGE, &[(2, fill(9))], 2, 5).unwrap();
    assert_eq!(file.bytes().len() as u64, WAL_HEADER + 2 * FRAME);
    let index = scan(file.bytes());
    assert_eq!(index.page_offset(2), Some(content_at(1)));
    assert_eq!(index.page_offset(3), None);
    assert_eq!(index.db_size(), 2);
}

#[test]
fn a_big_endian_wal_stays_big_endian() {
    let mut file = MemStorage::new(wal(true, &[frame(2, 2, 1)]));
    let index = scan(file.bytes());
    append_commit(&mut file, &index, PAGE, &[(2, fill(9))], 2, 5).unwrap();
    let bytes = file.bytes();
    assert_eq!(bytes[..4], 0x377f_0683u32.to_be_bytes());
    let index = scan(bytes);
    assert_eq!(index.page_offset(2), Some(content_at(1)));
    assert_eq!(index.db_size(), 2);
}

#[test]
fn a_file_that_is_not_a_wal_is_replaced() {
    let mut file = MemStorage::new(vec![7; 100]);
    append_commit(&mut file, &WalIndex::empty(), PAGE, &[(2, fill(9))], 2, 5).unwrap();
    assert_eq!(file.bytes().len() as u64, WAL_HEADER + FRAME);
    let index = scan(file.bytes());
    assert_eq!(index.page_offset(2), Some(content_at(0)));
    assert_eq!(index.db_size(), 2);
}

#[test]
fn a_write_error_of_the_wal_is_an_error() {
    let mut failing = FailingWrites(MemStorage::new(vec![0; 8]));
    let err = append_commit(
        &mut failing,
        &WalIndex::empty(),
        PAGE,
        &[(2, fill(5))],
        2,
        1,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Io(_)), "{err}");
    // The other operations of the storage work.
    assert_eq!(failing.size().unwrap(), 8);
    failing.read_at(0, &mut [0; 8]).unwrap();
    failing.set_size(8).unwrap();
    failing.sync().unwrap();
}

#[test]
fn a_commit_in_wal_mode_appends_frames_and_keeps_the_file() {
    let (mut pager, db, wal_file) = wal_pager(3);
    let before = db.bytes();
    let counter = pager.header().change_counter;
    pager.write_page(2, fill(9)).unwrap();
    pager.commit().unwrap();
    assert_eq!(db.bytes(), before);
    assert_eq!(wal_file.bytes().len() as u64, WAL_HEADER + 2 * FRAME);
    assert_eq!(pager.read_page(2).unwrap(), fill(9));
    let page1 = pager.read_page(1).unwrap();
    assert_eq!((page1[18], page1[19]), (2, 2));

    let mut reopened = reopen(&db, &wal_file);
    assert_eq!(reopened.read_page(2).unwrap(), fill(9));
    assert_eq!(reopened.page_count(), 3);
    assert_eq!(reopened.header().change_counter, counter.wrapping_add(1));
}

#[test]
fn two_commits_and_a_rollback() {
    let (mut pager, db, wal_file) = wal_pager(3);
    pager.write_page(2, fill(9)).unwrap();
    pager.commit().unwrap();
    pager.write_page(3, fill(7)).unwrap();
    pager.rollback();
    assert_eq!(wal_file.bytes().len() as u64, WAL_HEADER + 2 * FRAME);
    assert_eq!(pager.read_page(3).unwrap(), fill(3));
    pager.write_page(3, fill(8)).unwrap();
    pager.commit().unwrap();

    let mut reopened = reopen(&db, &wal_file);
    assert_eq!(reopened.read_page(2).unwrap(), fill(9));
    assert_eq!(reopened.read_page(3).unwrap(), fill(8));
    assert_eq!(wal_file.bytes().len() as u64, WAL_HEADER + 4 * FRAME);
}

#[test]
fn a_new_page_without_content_gets_a_frame() {
    let (mut pager, db, wal_file) = wal_pager(3);
    assert_eq!(pager.allocate_page().unwrap(), 4);
    pager.commit().unwrap();
    let mut reopened = reopen(&db, &wal_file);
    assert_eq!(reopened.page_count(), 4);
    assert_eq!(reopened.read_page(4).unwrap(), vec![0; PAGE as usize]);
}

#[test]
fn a_failed_wal_commit_blocks_the_pager() {
    let db = MemStorage::new(wal_database(3));
    let mut pager = Pager::with_wal(
        Box::new(db.clone()),
        Box::new(MemStorage::default()),
        Box::new(FailingWrites(MemStorage::default())),
    )
    .unwrap();
    pager.write_page(2, fill(9)).unwrap();
    let err = pager.commit().unwrap_err();
    assert!(matches!(err, Error::Io(_)), "{err}");
    let err = pager.read_page(2).unwrap_err();
    assert!(matches!(err, Error::Io(_)), "{err}");
    assert_eq!(db.bytes(), wal_database(3));
}

#[test]
fn a_failed_checkpoint_gives_the_error() {
    let db = MemStorage::new(wal_database(3));
    let mut pager = Pager::with_wal(
        Box::new(FailingWrites(db.clone())),
        Box::new(MemStorage::default()),
        Box::new(MemStorage::default()),
    )
    .unwrap();
    pager.write_page(2, fill(9)).unwrap();
    pager.commit().unwrap();
    let err = pager.checkpoint_all().unwrap_err();
    assert_eq!(err, Error::Io("disk full".into()));
    assert_eq!(db.bytes(), wal_database(3));
}

/// A storage that reads like `inner`, except that a read at `failing` fails.
struct FailAt {
    inner: MemStorage,
    failing: u64,
}

impl Storage for FailAt {
    fn size(&mut self) -> Result<u64> {
        self.inner.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if offset == self.failing {
            return Err(Error::Io("the test cannot read this page".into()));
        }
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        self.inner.write_at(offset, bytes)
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        self.inner.set_size(size)
    }

    fn sync(&mut self) -> Result<()> {
        self.inner.sync()
    }
}

#[test]
fn a_wal_page_one_that_cannot_be_read_is_corrupt() {
    // The scan reads each frame from its start; the pager then reads the
    // header of page 1 at the content of the frame, which fails here.
    let wal_file = FailAt {
        inner: MemStorage::new(wal(false, &[frame(1, 1, 9)])),
        failing: content_at(0),
    };
    let opened = Pager::with_wal(
        Box::new(MemStorage::new(wal_database(3))),
        Box::new(MemStorage::default()),
        Box::new(wal_file),
    );
    let err = opened
        .err()
        .expect("the pager opened over an unreadable page 1 of the WAL");
    assert!(
        matches!(&err, Error::Corrupt(text) if text.starts_with("cannot read page 1 of the WAL")),
        "{err}"
    );
}

#[test]
fn fail_at_writes_like_its_inner_storage() {
    let inner = MemStorage::default();
    let mut file = FailAt {
        inner: inner.clone(),
        failing: 0,
    };
    file.write_at(1, &[7, 8]).unwrap();
    file.sync().unwrap();
    assert_eq!(inner.bytes(), vec![0, 7, 8]);
    file.set_size(1).unwrap();
    assert_eq!(inner.bytes(), vec![0]);
}

#[test]
fn a_wal_commit_keeps_the_index_in_the_shm_file() {
    let dir = std::env::temp_dir().join(format!("rsqlite-{}-wal-shm", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let shm = dir.join("a.db-shm");
    std::fs::write(dir.join("a.db"), wal_database(3)).unwrap();
    std::fs::write(&shm, b"x").unwrap();
    // The number of the last frame in the first copy of the header.
    let last_frame = || {
        let bytes = std::fs::read(&shm).unwrap();
        assert_eq!(bytes.len(), 32768);
        assert_eq!(bytes[..48], bytes[48..96]);
        u32::from_ne_bytes([bytes[16], bytes[17], bytes[18], bytes[19]])
    };

    let mut pager = Pager::open(dir.join("a.db")).unwrap();
    pager.write_page(2, fill(9)).unwrap();
    pager.commit().unwrap();
    assert_eq!(last_frame(), 2);
    assert!(dir.join("a.db-wal").exists());

    // No shm file now: the next connection makes it. The WAL is there, as
    // after a stop of the program: the close removes it.
    let (file, wal_file) = (dir.join("a.db"), dir.join("a.db-wal"));
    let pair = [&file, &wal_file].map(|path| std::fs::read(path).unwrap());
    drop(pager);
    assert!(!wal_file.exists() && !shm.exists());
    std::fs::write(&file, &pair[0]).unwrap();
    std::fs::write(&wal_file, &pair[1]).unwrap();
    let mut pager = Pager::open(dir.join("a.db")).unwrap();
    pager.write_page(2, fill(8)).unwrap();
    pager.commit().unwrap();
    assert_eq!(last_frame(), 4);

    // A folder cannot be opened as the shm file: the access gives an error.
    drop(pager);
    assert!(!shm.exists());
    std::fs::create_dir(&shm).unwrap();
    let err = Pager::open(dir.join("a.db")).err().unwrap();
    assert!(matches!(err, Error::Io(_)), "{err}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_database_with_mixed_versions_is_refused() {
    for (write, read) in [(2, 1), (1, 2)] {
        let mut header = Header::new(PAGE, 3);
        (header.write_version, header.read_version) = (write, read);
        let mut bytes = database(3);
        bytes[..HEADER_SIZE].copy_from_slice(&header.to_bytes());
        let mut pager = Pager::with_wal(
            Box::new(MemStorage::new(bytes)),
            Box::new(MemStorage::default()),
            Box::new(MemStorage::default()),
        )
        .unwrap();
        let err = pager.write_page(2, fill(9)).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");
    }
}

/// A pager in delete mode on a database of `pages` pages. Its storages
/// share their bytes with the storages that the test keeps.
fn delete_pager(pages: u32) -> (Pager, MemStorage, MemStorage) {
    let db = MemStorage::new(database(pages));
    let wal_file = MemStorage::default();
    let pager = Pager::with_wal(
        Box::new(db.clone()),
        Box::new(MemStorage::default()),
        Box::new(wal_file.clone()),
    )
    .unwrap();
    (pager, db, wal_file)
}

#[test]
fn switch_to_wal_changes_header_bytes_and_keeps_pages() {
    let (mut pager, db, wal_file) = delete_pager(3);
    let before: Vec<Vec<u8>> = (2..=3).map(|n| pager.read_page(n).unwrap()).collect();
    pager.set_journal_mode(true).unwrap();
    let bytes = db.bytes();
    assert_eq!((bytes[18], bytes[19]), (2, 2));
    assert!(wal_file.bytes().is_empty());
    assert!(!pager.in_transaction());
    let after: Vec<Vec<u8>> = (2..=3).map(|n| pager.read_page(n).unwrap()).collect();
    assert_eq!(before, after);

    let mut reopened = reopen(&db, &wal_file);
    assert_eq!(reopened.header().write_version, 2);
    assert_eq!(reopened.read_page(3).unwrap(), fill(3));
}

#[test]
fn switch_a_new_database_to_wal() {
    let db = MemStorage::default();
    let wal_file = MemStorage::default();
    let mut pager = Pager::with_wal(
        Box::new(db.clone()),
        Box::new(MemStorage::default()),
        Box::new(wal_file.clone()),
    )
    .unwrap();
    pager.set_journal_mode(true).unwrap();
    let bytes = db.bytes();
    assert_eq!((bytes[18], bytes[19]), (2, 2));
    assert!(wal_file.bytes().is_empty());
}

#[test]
fn switch_to_delete_with_an_empty_wal() {
    let (mut pager, db, wal_file) = wal_pager(3);
    pager.set_journal_mode(false).unwrap();
    let bytes = db.bytes();
    assert_eq!((bytes[18], bytes[19]), (1, 1));
    assert!(wal_file.bytes().is_empty());
    assert!(!pager.in_transaction());
}

#[test]
fn switch_to_delete_with_frames_copies_them() {
    let (mut pager, db, wal_file) = wal_pager(3);
    pager.write_page(2, fill(9)).unwrap();
    pager.commit().unwrap();
    pager.set_journal_mode(false).unwrap();
    let bytes = db.bytes();
    assert_eq!((bytes[18], bytes[19]), (1, 1));
    assert_eq!(db_page(&db, 2), fill(9));
    assert!(wal_file.bytes().is_empty());
    assert!(!pager.in_transaction());
    assert_eq!(pager.read_page(2).unwrap(), fill(9));
    assert_eq!(pager.read_page(3).unwrap(), fill(3));
}

#[test]
fn switch_to_delete_without_a_wal_file_is_unsupported() {
    let db = MemStorage::new(wal_database(3));
    let mut pager = Pager::from_storage(Box::new(db.clone())).unwrap();
    let err = pager.set_journal_mode(false).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
    assert_eq!(db.bytes(), wal_database(3));
    assert_eq!(pager.read_page(3).unwrap(), fill(3));
}

#[test]
fn switch_to_wal_without_a_wal_file_is_unsupported() {
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(database(3)))).unwrap();
    let err = pager.set_journal_mode(true).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
    assert!(!pager.in_transaction());
}

#[test]
fn a_second_switch_to_the_same_mode_changes_nothing() {
    let (mut pager, db, _wal_file) = delete_pager(3);
    let before = db.bytes();
    pager.set_journal_mode(false).unwrap();
    assert_eq!(db.bytes(), before);
    assert!(!pager.in_transaction());

    let (mut wal_pager, wal_db, _) = wal_pager(3);
    let before = wal_db.bytes();
    wal_pager.set_journal_mode(true).unwrap();
    assert_eq!(wal_db.bytes(), before);
}

#[test]
fn a_journal_mode_switch_in_a_transaction_is_an_error() {
    let (mut pager, db, _wal_file) = delete_pager(3);
    pager.write_page(2, fill(9)).unwrap();
    let err = pager.set_journal_mode(true).unwrap_err();
    assert!(matches!(err, Error::Sql(_)), "{err}");
    assert!(pager.in_transaction());
    pager.rollback();
    assert_eq!((db.bytes()[18], db.bytes()[19]), (1, 1));
}

/// The bytes of page `number` of the database file `db`.
fn db_page(db: &MemStorage, number: u32) -> Vec<u8> {
    let bytes = db.bytes();
    let start = (number as usize - 1) * PAGE as usize;
    bytes[start..start + PAGE as usize].to_vec()
}

#[test]
fn checkpoint_copies_the_newest_page_versions() {
    let (mut pager, db, wal_file) = wal_pager(3);
    assert_eq!(pager.wal_frames(), Some(0));
    pager.write_page(2, fill(1)).unwrap();
    pager.commit().unwrap();
    pager.write_page(2, fill(2)).unwrap();
    pager.commit().unwrap();
    assert_eq!(pager.wal_frames(), Some(4));
    assert_eq!(pager.checkpoint_all().unwrap(), Some(4));
    assert_eq!(db_page(&db, 2), fill(2));
    assert_eq!(db.bytes().len() as u64, 3 * PAGE as u64);
    assert_eq!(wal_file.bytes().len(), 0);
    assert_eq!(pager.wal_frames(), Some(0));
    assert_eq!(pager.read_page(2).unwrap(), fill(2));
}

#[test]
fn a_commit_after_a_checkpoint_starts_a_new_wal() {
    let (mut pager, db, wal_file) = wal_pager(3);
    pager.write_page(2, fill(1)).unwrap();
    pager.commit().unwrap();
    pager.checkpoint_all().unwrap();
    pager.write_page(3, fill(5)).unwrap();
    pager.commit().unwrap();
    assert_eq!(wal_file.bytes().len() as u64, WAL_HEADER + 2 * FRAME);
    let mut reopened = reopen(&db, &wal_file);
    assert_eq!(reopened.read_page(3).unwrap(), fill(5));
    assert_eq!(reopened.read_page(2).unwrap(), fill(1));
}

#[test]
fn checkpoint_in_delete_mode_does_nothing() {
    let (mut pager, db, wal_file) = delete_pager(3);
    let before = db.bytes();
    assert_eq!(pager.wal_frames(), None);
    assert_eq!(pager.checkpoint_all().unwrap(), None);
    assert_eq!(db.bytes(), before);
    assert_eq!(wal_file.bytes().len(), 0);
}

#[test]
fn checkpoint_ignores_frames_that_are_not_committed() {
    let (mut pager, db, wal_file) = wal_pager(3);
    pager.write_page(2, fill(9)).unwrap();
    pager.commit().unwrap();
    // A frame after the last commit frame, with db_pages 0: it is not a commit.
    let mut wal_storage = wal_file.clone();
    let index = WalIndex::scan(&mut wal_storage, PAGE).unwrap();
    append_commit(&mut wal_storage, &index, PAGE, &[(3, fill(7))], 0, 1).unwrap();
    assert!(wal_file.bytes().len() as u64 > WAL_HEADER + 2 * FRAME);
    assert_eq!(pager.checkpoint_all().unwrap(), Some(2));
    assert_ne!(db_page(&db, 3), fill(7));
    assert_eq!(db_page(&db, 2), fill(9));
    assert_eq!(wal_file.bytes().len(), 0);
}

#[test]
fn checkpoint_in_a_transaction_is_an_error() {
    let (mut pager, _db, _wal_file) = wal_pager(3);
    pager.begin().unwrap();
    assert!(is_locked_table(&pager.checkpoint_all()));
    pager.rollback();
}

#[test]
fn checkpoint_of_an_index_without_commits_writes_nothing() {
    let bytes = wal(false, &[frame(2, 0, 1)]);
    let index = scan(bytes.clone());
    let mut wal_file = MemStorage::new(bytes);
    let mut db = MemStorage::new(database(3));
    let before = db.bytes();
    assert_eq!(checkpoint(&mut wal_file, &mut db, &index, PAGE).unwrap(), 0);
    assert_eq!(db.bytes(), before);
    assert_eq!(wal_file.bytes().len(), 0);
}

#[test]
fn the_wal_resets_at_1000_frames() {
    let (mut pager, db, wal_file) = wal_pager(3);
    // Each commit appends two frames: page 1 and page 2.
    for round in 0..600u32 {
        pager.write_page(2, fill((round % 256) as u8)).unwrap();
        pager.commit().unwrap();
        assert!(pager.wal_frames().unwrap() < 1000, "round {round}");
    }
    assert!((wal_file.bytes().len() as u64) < WAL_HEADER + 1000 * FRAME);
    assert_eq!(pager.read_page(2).unwrap(), fill((599 % 256) as u8));
    let mut reopened = reopen(&db, &wal_file);
    assert_eq!(reopened.read_page(2).unwrap(), fill((599 % 256) as u8));
    assert_eq!(reopened.page_count(), 3);
}

#[test]
fn checkpoint_in_a_transaction_of_delete_mode_is_an_error() {
    let (mut pager, db, _wal_file) = delete_pager(3);
    pager.begin().unwrap();
    assert!(is_locked_table(&pager.checkpoint_all()));
    pager.rollback();
    assert_eq!(db.bytes().len() as u64, 3 * PAGE as u64);
}

#[test]
fn an_empty_wal_repeats_the_count_of_the_last_checkpoint() {
    let (mut pager, _db, wal_file) = wal_pager(3);
    pager.write_page(2, fill(1)).unwrap();
    pager.commit().unwrap();
    let mut frames = |mode| pager.checkpoint(mode).unwrap().unwrap().frames;
    assert_eq!(frames(CheckpointMode::Passive), Some((2, 2)));
    assert_eq!(frames(CheckpointMode::Full), Some((2, 2)));
    assert_eq!(frames(CheckpointMode::Truncate), Some((0, 0)));
    assert_eq!(frames(CheckpointMode::Restart), Some((0, 0)));
    assert_eq!(pager.wal_frames(), Some(0));
    assert_eq!(wal_file.bytes().len(), 0);
}
