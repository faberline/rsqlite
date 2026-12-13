//! Tests of the index of the WAL in the `-shm` file: the format, the
//! search, the build and the locks. Some tests use the reference `sqlite3`
//! program: it writes a WAL, and the tests read its `-shm` file, or they make
//! the file that the program then uses.

use super::file::{FileStorage, MemStorage};
use super::lock::ShmByte;
use super::tests_faulty::Rng;
use super::tests_wal::{frame, wal, PAGE};
use super::wal::{checksum, WalIndex};
use super::wal_shm::{
    wal_content_offset, ShmFile, ShmHeader, ShmIo, WalShm, BLOCK, MARKS, MARK_FREE,
};
use crate::error::{Error, Result};
use crate::reference::{Sqlite3, TempDir};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One call of a [`MemShm`].
#[derive(Clone, Debug, PartialEq)]
enum Op {
    Read(u64, usize),
    Write(u64, usize),
    Fence,
}

/// A `-shm` file in memory. It records its calls, and it can stop after some
/// writes, as a crash does.
#[derive(Default)]
struct MemShm {
    bytes: Vec<u8>,
    ops: Vec<Op>,
    /// The number of writes that still work. `None` for no limit.
    writes_left: Option<usize>,
}

impl MemShm {
    fn with(bytes: Vec<u8>) -> MemShm {
        MemShm {
            bytes,
            ..MemShm::default()
        }
    }

    fn writes(&self) -> usize {
        let is_write = |op: &&Op| matches!(op, Op::Write(..));
        self.ops.iter().filter(is_write).count()
    }
}

impl ShmIo for MemShm {
    fn size(&mut self) -> Result<u64> {
        Ok(self.bytes.len() as u64)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.ops.push(Op::Read(offset, buf.len()));
        for (k, byte) in buf.iter_mut().enumerate() {
            *byte = self.bytes.get(offset as usize + k).copied().unwrap_or(0);
        }
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        if self.writes_left == Some(0) {
            return Err(Error::Io("the write stopped".into()));
        }
        if let Some(left) = self.writes_left.as_mut() {
            *left -= 1;
        }
        self.ops.push(Op::Write(offset, bytes.len()));
        let end = offset as usize + bytes.len();
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        self.bytes[offset as usize..end].copy_from_slice(bytes);
        Ok(())
    }

    fn grow(&mut self, size: u64) -> Result<()> {
        if (self.bytes.len() as u64) < size {
            self.bytes.resize(size as usize, 0);
        }
        Ok(())
    }

    fn fence(&mut self) {
        self.ops.push(Op::Fence);
    }
}

fn mem() -> WalShm<MemShm> {
    WalShm::new(MemShm::default())
}

fn header(last_frame: u32) -> ShmHeader {
    ShmHeader {
        change: 7,
        page_size: 4096,
        big_endian: false,
        last_frame,
        db_pages: 3,
        frame_sum: (11, 12),
        salts: [1, 2, 3, 4, 5, 6, 7, 8],
    }
}

/// Make both copies of the header in `bytes` have a correct checksum again.
fn fix_sums(bytes: &mut [u8]) {
    for start in [0, 48] {
        let copy = &bytes[start..start + 40];
        let sum = checksum(cfg!(target_endian = "big"), copy, (0, 0));
        bytes[start + 40..start + 44].copy_from_slice(&sum.0.to_ne_bytes());
        bytes[start + 44..start + 48].copy_from_slice(&sum.1.to_ne_bytes());
    }
}

/// The frame of `page` that is the newest one not after `last`, by a look
/// at all frames: the model of the search.
fn model(pages: &[u32], last: u32, page: u32) -> Option<u32> {
    let last = last.min(pages.len() as u32);
    (1..=last).rev().find(|k| pages[*k as usize - 1] == page)
}

// The header.

#[test]
fn a_header_goes_to_the_file_and_comes_back() {
    for page_size in [512, 4096, 32768, 65536] {
        for big_endian in [false, true] {
            let mut shm = mem();
            let want = ShmHeader {
                page_size,
                big_endian,
                ..header(9)
            };
            assert_eq!(shm.read_header().unwrap(), None);
            shm.write_header(&want).unwrap();
            assert_eq!(shm.read_header().unwrap(), Some(want));
            assert_eq!(shm.read_header_again(2).unwrap(), Some(want));
            let bytes = &shm.io().bytes;
            assert_eq!(bytes.len() as u64, BLOCK);
            assert_eq!(bytes[..48], bytes[48..96]);
            // The fields: version, an unused word, the change counter, the
            // mark "initialized", the page size (65536 is 1).
            assert_eq!(bytes[..4], 3_007_000u32.to_ne_bytes());
            assert_eq!(bytes[4..8], [0; 4]);
            assert_eq!(bytes[8..12], 7u32.to_ne_bytes());
            assert_eq!((bytes[12], bytes[13]), (1, u8::from(big_endian)));
            let stored = u16::try_from(page_size).unwrap_or(1);
            assert_eq!(bytes[14..16], stored.to_ne_bytes());
            assert_eq!(bytes[16..20], 9u32.to_ne_bytes());
            assert_eq!(bytes[20..24], 3u32.to_ne_bytes());
            assert_eq!(bytes[24..28], 11u32.to_ne_bytes());
            assert_eq!(bytes[28..32], 12u32.to_ne_bytes());
            assert_eq!(bytes[32..40], [1, 2, 3, 4, 5, 6, 7, 8]);
        }
    }
}

#[test]
fn a_header_that_is_not_good_is_not_used() {
    let mut good = mem();
    good.write_header(&header(5)).unwrap();
    let good = good.io().bytes.clone();

    let check = |name: &str, bytes: Vec<u8>| {
        let mut shm = WalShm::new(MemShm::with(bytes));
        assert_eq!(shm.read_header().unwrap(), None, "{name}");
        assert_eq!(shm.read_header_again(3).unwrap(), None, "{name}");
    };
    check("no file", Vec::new());
    check("zero bytes", vec![0; 96]);
    let mut bytes = good.clone();
    bytes[16] ^= 1;
    check("the copies are not equal", bytes);
    let mut bytes = good.clone();
    bytes[16] ^= 1;
    bytes[48 + 16] ^= 1;
    check("the checksum is wrong", bytes);
    let mut bytes = good.clone();
    bytes[12] = 0;
    bytes[48 + 12] = 0;
    fix_sums(&mut bytes);
    check("the index is not initialized", bytes);
    let mut bytes = good.clone();
    bytes[0] ^= 1;
    bytes[48] ^= 1;
    fix_sums(&mut bytes);
    check("another version", bytes);
    for size in [0u16, 2, 256, 1000, 3] {
        let mut bytes = good.clone();
        bytes[14..16].copy_from_slice(&size.to_ne_bytes());
        bytes[48 + 14..48 + 16].copy_from_slice(&size.to_ne_bytes());
        fix_sums(&mut bytes);
        check(&format!("page size {size}"), bytes);
    }
    // The control: the same bytes with a correct checksum are used.
    let mut shm = WalShm::new(MemShm::with(good));
    assert_eq!(shm.read_header().unwrap(), Some(header(5)));
}

#[test]
fn a_reader_tries_a_given_number_of_times() {
    let mut shm = mem();
    assert_eq!(shm.read_header_again(0).unwrap(), None);
    assert!(shm.io().ops.is_empty());
    assert_eq!(shm.read_header_again(3).unwrap(), None);
    // Each try reads the two copies.
    let reads = shm.io().ops.iter().filter(|op| matches!(op, Op::Read(..)));
    assert_eq!(reads.count(), 6);
}

#[test]
fn the_reader_and_the_writer_keep_the_order_of_the_format() {
    let mut shm = mem();
    shm.read_header().unwrap();
    // The reader: the first copy, a fence, the second copy.
    assert_eq!(shm.io().ops, [Op::Read(0, 48), Op::Fence, Op::Read(48, 48)]);
    shm.io().ops.clear();
    shm.write_header(&header(1)).unwrap();
    // The writer: a fence, the second copy, a fence, the first copy.
    assert_eq!(
        shm.io().ops,
        [
            Op::Fence,
            Op::Write(48, 48),
            Op::Fence,
            Op::Write(0, 48),
            Op::Fence
        ]
    );
    shm.invalidate().unwrap();
    assert_eq!(shm.io().bytes[..96], [0; 96]);
    assert_eq!(shm.read_header().unwrap(), None);
}

#[test]
fn the_checkpoint_data_has_its_places() {
    let mut shm = mem();
    assert_eq!(shm.backfill().unwrap(), 0);
    shm.set_backfill(21).unwrap();
    shm.set_backfill_attempted(22).unwrap();
    for mark in 0..MARKS {
        shm.set_read_mark(mark, 30 + mark as u32).unwrap();
    }
    assert_eq!(shm.backfill().unwrap(), 21);
    assert_eq!(shm.backfill_attempted().unwrap(), 22);
    for mark in 0..MARKS {
        assert_eq!(shm.read_mark(mark).unwrap(), 30 + mark as u32);
    }
    let bytes = &shm.io().bytes;
    assert_eq!(bytes.len() as u64, BLOCK);
    assert_eq!(bytes[96..100], 21u32.to_ne_bytes());
    assert_eq!(bytes[100..104], 30u32.to_ne_bytes());
    assert_eq!(bytes[116..120], 34u32.to_ne_bytes());
    assert_eq!(bytes[128..132], 22u32.to_ne_bytes());
    assert!(matches!(shm.read_mark(MARKS), Err(Error::Corrupt(_))));
    assert!(matches!(
        shm.set_read_mark(MARKS, 1),
        Err(Error::Corrupt(_))
    ));
}

// The page numbers and the hash tables.

/// An index with `count` frames: the page of frame k is `page(k)`.
fn index_of(count: u32, page: impl Fn(u32) -> u32) -> (WalShm<MemShm>, Vec<u32>) {
    let pages: Vec<u32> = (1..=count).map(page).collect();
    let mut shm = mem();
    shm.add_frames(1, &pages).unwrap();
    (shm, pages)
}

#[test]
fn frames_at_the_edges_of_the_blocks_are_found() {
    // Frames 4061 and 4062 have pages with the same first place in the hash
    // table: the entry of the second one is on the next place.
    let page_of = |k: u32| match k {
        4061 => 77 + 3 * 8192,
        4062 => 77,
        _ => k + 1000,
    };
    let (mut shm, _) = index_of(8200, page_of);
    // A frame, the place of its page number, and the number of the frame in
    // its block: 136 in the first block, then 32768 for each block.
    let places = [
        (1, 136, 1),
        (2, 140, 2),
        (4062, 136 + 4 * 4061, 4062),
        (4063, 32768, 1),
        (4064, 32772, 2),
        (8158, 32768 + 4 * 4095, 4096),
        (8159, 65536, 1),
        (8200, 65536 + 4 * 41, 42),
    ];
    let bytes = shm.io().bytes.clone();
    for (frame, place, rel) in places {
        let page = page_of(frame);
        assert_eq!(bytes[place..place + 4], page.to_ne_bytes(), "frame {frame}");
        assert_eq!(shm.page_at(frame).unwrap(), page);
        // The hash entry is the number of the frame in its block: it is on
        // the chain of the page, before the first empty place.
        let table = place / 32768 * 32768 + 16384;
        let mut slot = page as usize * 383 % 8192;
        loop {
            let at = table + 2 * slot;
            let entry = u16::from_ne_bytes([bytes[at], bytes[at + 1]]);
            assert_ne!(entry, 0, "frame {frame}");
            if usize::from(entry) == rel {
                break;
            }
            slot = (slot + 1) % 8192;
        }
    }
    for frame in [1, 2, 4061, 4062, 4063, 4064, 8158, 8159, 8160, 8200] {
        let page = page_of(frame);
        assert_eq!(shm.find(8200, page).unwrap(), Some(frame), "frame {frame}");
        assert_eq!(shm.find(frame, page).unwrap(), Some(frame));
        // Not after the last frame: the frame is not seen.
        assert_eq!(shm.find(frame - 1, page).unwrap(), None);
    }
    assert_eq!(shm.find(8200, 5).unwrap(), None);
    assert_eq!(shm.page_at(0).unwrap(), 0);
    assert_eq!(shm.page_at(8201).unwrap(), 0);
}

#[test]
fn the_newest_frame_that_is_not_after_the_last_frame_wins() {
    // The same page in many frames, across the blocks.
    let (mut shm, pages) = index_of(9000, |k| k % 7 + 1);
    for last in [1, 6, 7, 8, 4062, 4063, 4069, 8158, 8159, 9000] {
        for page in 0..10 {
            assert_eq!(
                shm.find(last, page).unwrap(),
                model(&pages, last, page),
                "last {last}, page {page}"
            );
        }
    }
    // A page in an old block only: the search goes back to it.
    let (mut shm, _) = index_of(9000, |k| if k == 5 { 99 } else { 1 });
    assert_eq!(shm.find(9000, 99).unwrap(), Some(5));
    assert_eq!(shm.find(4, 99).unwrap(), None);
}

#[test]
fn pages_with_the_same_hash_are_found() {
    // The hash is the page times 383, modulo 8192: 5, 5 + 8192 and
    // 5 + 16384 have the same first place, and 6 has the next one.
    let order = [5, 5 + 8192, 6, 5 + 16384, 5, 6, 5 + 8192];
    let (mut shm, pages) = index_of(order.len() as u32, |k| order[k as usize - 1]);
    for last in 1..=order.len() as u32 {
        for page in [5, 6, 5 + 8192, 5 + 16384, 7] {
            assert_eq!(shm.find(last, page).unwrap(), model(&pages, last, page));
        }
    }
    // A long chain: 20 pages with one hash, 300 frames.
    let (mut shm, pages) = index_of(300, |k| 1 + (k % 20) * 8192);
    for last in [1, 19, 20, 21, 299, 300] {
        for m in 0..21 {
            let page = 1 + m * 8192;
            assert_eq!(shm.find(last, page).unwrap(), model(&pages, last, page));
        }
    }
}

#[test]
fn an_index_with_no_frames_finds_nothing() {
    let mut shm = mem();
    assert_eq!(shm.find(0, 1).unwrap(), None);
    shm.add_frames(1, &[]).unwrap();
    assert!(shm.io().ops.is_empty());
    // No page 0: it is not a page number.
    let (mut shm, _) = index_of(3, |k| k);
    assert_eq!(shm.find(3, 0).unwrap(), None);
    // A header with no frame, and a file of one block.
    let mut shm = mem();
    shm.write_header(&header(0)).unwrap();
    assert_eq!(shm.find(0, 5).unwrap(), None);
    shm.remove_after(0).unwrap();
}

#[test]
fn a_frame_number_that_does_not_fit_is_an_error() {
    let mut shm = mem();
    assert!(matches!(shm.add_frames(0, &[1]), Err(Error::Corrupt(_))));
    assert!(matches!(
        shm.add_frames(u32::MAX, &[1, 2]),
        Err(Error::Corrupt(_))
    ));
    assert!(shm.io().ops.is_empty());
    // A header that names a frame past the end of the file.
    assert!(matches!(shm.find(1, 5), Err(Error::Corrupt(_))));
    let (mut shm, _) = index_of(10, |k| k);
    assert!(matches!(shm.find(4063, 5), Err(Error::Corrupt(_))));
    assert!(matches!(shm.find(u32::MAX, 5), Err(Error::Corrupt(_))));
}

#[test]
fn the_page_numbers_and_then_the_hash_entries_are_written() {
    let mut shm = mem();
    shm.add_frames(4060, &[7, 8, 9, 10]).unwrap();
    let ops = shm.io().ops.clone();
    // The page numbers of the first block (3 frames), the hash entries of
    // these frames, then the same for the second block, and a fence at the
    // end. Each group of page numbers is before the hash entries.
    let table = 16384;
    let slot = |page: u32| 2 * u64::from(page * 383 % 8192);
    let no_fence: Vec<Op> = ops.iter().filter(|op| **op != Op::Fence).cloned().collect();
    assert_eq!(
        no_fence,
        [
            Op::Write(136 + 4 * 4059, 12),
            Op::Read(table, 16384),
            Op::Write(table + slot(7), 2),
            Op::Write(table + slot(8), 2),
            Op::Write(table + slot(9), 2),
            Op::Write(32768, 4),
            Op::Read(32768 + table, 16384),
            Op::Write(32768 + table + slot(10), 2),
        ]
    );
    assert_eq!(ops.last(), Some(&Op::Fence));
    assert_eq!(shm.io().bytes.len() as u64, 2 * BLOCK);
    for (frame, page) in [(4060, 7), (4061, 8), (4062, 9), (4063, 10)] {
        assert_eq!(shm.find(4063, page).unwrap(), Some(frame));
    }
}

#[test]
fn the_entries_after_a_frame_are_removed() {
    // The pages of 40 values with one first place: the chains are long, so
    // a removal that makes a hole in a chain would show.
    let page = |k: u32| 1 + (k % 20) * 8192 + if k.is_multiple_of(3) { 8192 * 20 } else { 0 };
    let (mut shm, pages) = index_of(9000, page);
    for last in [8159, 8158, 5000, 4063, 4062, 100, 1, 0] {
        shm.remove_after(last).unwrap();
        for at in [last, last / 2, 1].into_iter().filter(|at| *at <= last) {
            for m in 0..41 {
                let page = 1 + m * 8192;
                assert_eq!(
                    shm.find(at, page).unwrap(),
                    model(&pages, at, page),
                    "last {last}, at {at}, page {page}"
                );
            }
        }
        // The frames after `last` have no entry: a search with the last
        // frame of the full index finds only older frames.
        if last > 0 {
            for m in 0..41 {
                let page = 1 + m * 8192;
                assert_eq!(shm.find(8160, page).unwrap(), model(&pages, last, page));
            }
        }
    }
}

#[test]
fn a_hash_table_that_is_full_or_wrong_is_an_error() {
    let corrupt = |result: Result<Option<u32>>| matches!(result, Err(Error::Corrupt(_)));
    // Block 0 has all entries set: no empty place ends the search.
    let mut bytes = vec![0u8; 32768];
    for slot in 0..8192 {
        bytes[16384 + 2 * slot..16384 + 2 * slot + 2].copy_from_slice(&1u16.to_ne_bytes());
    }
    let mut shm = WalShm::new(MemShm::with(bytes));
    assert!(corrupt(shm.find(1, 9)));
    assert!(matches!(
        shm.add_frames(2, &[9]),
        Err(Error::Corrupt(m)) if m.contains("full")
    ));
    // An entry past the room of its block.
    for (block, entry) in [(0u64, 4063u16), (0, 9000), (1, 4097), (1, u16::MAX)] {
        let mut bytes = vec![0u8; 3 * 32768];
        let at = (block * 32768 + 16384) as usize + 2 * (9 * 383);
        bytes[at..at + 2].copy_from_slice(&entry.to_ne_bytes());
        let mut shm = WalShm::new(MemShm::with(bytes));
        assert!(corrupt(shm.find(8200, 9)), "block {block}, entry {entry}");
    }
}

#[test]
fn a_stopped_write_leaves_an_index_that_the_next_writer_can_use() {
    // A writer stops in `add_frames` after n writes. The next writer
    // removes the entries after the last commit and adds its frames again.
    let first: Vec<u32> = (0..50).map(|k| 100 + k % 9).collect();
    let second: Vec<u32> = (0..60).map(|k| 100 + k % 4).collect();
    let mut all = first.clone();
    all.extend(&second);
    let mut stopped = 0;
    for n in 0.. {
        let mut shm = mem();
        shm.add_frames(1, &first).unwrap();
        shm.io().writes_left = Some(n);
        let result = shm.add_frames(51, &second);
        shm.io().writes_left = None;
        stopped += usize::from(result.is_err());
        // The committed part is right while the second writer is cut.
        for page in 100..110 {
            let found = shm.find(50, page).unwrap();
            assert_eq!(found, model(&first, 50, page), "n {n}");
        }
        shm.remove_after(50).unwrap();
        shm.add_frames(51, &second).unwrap();
        for page in 100..110 {
            let found = shm.find(110, page).unwrap();
            assert_eq!(found, model(&all, 110, page), "n {n}");
        }
        if result.is_ok() {
            break;
        }
    }
    assert!(stopped > 10, "{stopped}");
}

// The build.

/// A WAL with `count` frames: the page of frame k is `page(k)`, and the last
/// frame commits `db_size`.
fn wal_of(count: u32, page: impl Fn(u32) -> u32, db_size: u32) -> Vec<u8> {
    let frames: Vec<_> = (1..=count)
        .map(|k| frame(page(k), if k == count { db_size } else { 0 }, k as u8))
        .collect();
    wal(false, &frames)
}

/// Check that the index finds in each page the frame that the scan of the
/// WAL finds.
fn assert_like_scan(shm: &mut WalShm<MemShm>, wal: &[u8], header: &ShmHeader, pages: u32) {
    let scan = WalIndex::scan(&mut MemStorage::new(wal.to_vec()), PAGE).unwrap();
    assert_eq!(header.last_frame, scan.frame_count(PAGE));
    assert_eq!(header.db_pages, scan.db_size());
    for page in 1..=pages {
        let found = shm.find(header.last_frame, page).unwrap();
        let offset = found.map(|frame| wal_content_offset(frame, PAGE));
        assert_eq!(offset, scan.page_offset(page), "page {page}");
    }
}

/// The two checksums of the frame `number` (from 1) of a WAL.
fn sum_of(wal: &[u8], number: usize) -> (u32, u32) {
    let at = 32 + (number - 1) * (24 + PAGE as usize) + 16;
    let word = |at: usize| u32::from_be_bytes(wal[at..at + 4].try_into().unwrap());
    (word(at), word(at + 4))
}

#[test]
fn the_build_gives_the_frames_of_the_scan() {
    let cases = [
        (1, 5),
        (30, 11),
        (4062, 300),
        (4063, 300),
        (8200, 3000),
        (8159, 7),
    ];
    for (count, pages) in cases {
        let wal = wal_of(count, |k| k % pages + 1, 9);
        let mut shm = mem();
        let header = shm.build(&mut MemStorage::new(wal.clone()), PAGE).unwrap();
        assert_eq!(shm.read_header().unwrap(), Some(header));
        assert_eq!(header.page_size, PAGE);
        assert_eq!(header.db_pages, 9);
        assert!(!header.big_endian);
        // The salts are the bytes of the WAL header, and the checksum of the
        // last frame is in the frame.
        assert_eq!(header.salts, wal[16..24]);
        assert_eq!(header.frame_sum, sum_of(&wal, count as usize));
        assert_like_scan(&mut shm, &wal, &header, pages + 2);
    }
}

#[test]
fn the_build_takes_the_frames_up_to_the_last_commit() {
    let frames = [
        frame(2, 3, 1),
        frame(3, 0, 2),
        frame(2, 4, 3),
        frame(5, 0, 4),
        frame(6, 0, 5),
    ];
    let mut bytes = wal(true, &frames);
    let mut shm = mem();
    let header = shm
        .build(&mut MemStorage::new(bytes.clone()), PAGE)
        .unwrap();
    assert_eq!(header.last_frame, 3);
    assert_eq!(header.db_pages, 4);
    assert!(header.big_endian);
    assert_eq!(shm.find(3, 2).unwrap(), Some(3));
    assert_eq!(shm.find(3, 3).unwrap(), Some(2));
    assert_eq!(shm.find(3, 5).unwrap(), None);
    assert_like_scan(&mut shm, &bytes, &header, 7);

    // A frame with a wrong checksum ends the walk: the commit after it is lost.
    let at = 32 + 2 * (24 + PAGE as usize) + 30;
    bytes[at] ^= 1;
    let header = shm
        .build(&mut MemStorage::new(bytes.clone()), PAGE)
        .unwrap();
    assert_eq!(header.last_frame, 1);
    assert_eq!(header.db_pages, 3);
    assert_like_scan(&mut shm, &bytes, &header, 7);
}

#[test]
fn the_build_of_a_wal_with_no_frame_or_no_header() {
    // A header and no frame: the checksum of the frame is that of the header.
    let bytes = wal(false, &[]);
    let mut shm = mem();
    let header = shm
        .build(&mut MemStorage::new(bytes.clone()), PAGE)
        .unwrap();
    assert_eq!((header.last_frame, header.db_pages), (0, 0));
    let word = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!(header.frame_sum, (word(24), word(28)));
    assert_eq!(header.salts, bytes[16..24]);
    assert_eq!(shm.find(0, 2).unwrap(), None);

    // A WAL for another page size, and a WAL with no byte.
    for (bytes, page_size) in [(wal_of(3, |k| k, 3), 4096), (Vec::new(), PAGE)] {
        let header = shm.build(&mut MemStorage::new(bytes), page_size).unwrap();
        assert_eq!((header.last_frame, header.db_pages), (0, 0));
        assert_eq!(header.frame_sum, (0, 0));
        assert_eq!(header.salts, [0; 8]);
        assert_eq!(shm.read_header().unwrap(), Some(header));
    }
}

#[test]
fn the_build_starts_the_checkpoint_data_again_and_clears_old_entries() {
    let mut shm = mem();
    shm.write_header(&header(5000)).unwrap();
    let old: Vec<u32> = (0..5000).map(|k| 500 + k % 17).collect();
    shm.add_frames(1, &old).unwrap();
    shm.set_backfill(900).unwrap();
    shm.set_backfill_attempted(901).unwrap();
    for mark in 0..MARKS {
        shm.set_read_mark(mark, 800 + mark as u32).unwrap();
    }
    let wal = wal_of(20, |k| k, 20);
    let header = shm.build(&mut MemStorage::new(wal), PAGE).unwrap();
    // The counter of the old header is 7.
    assert_eq!(header.change, 8);
    assert_eq!(shm.backfill().unwrap(), 0);
    assert_eq!(shm.backfill_attempted().unwrap(), 0);
    assert_eq!(shm.read_mark(0).unwrap(), 0);
    for mark in 1..MARKS {
        assert_eq!(shm.read_mark(mark).unwrap(), MARK_FREE);
    }
    // The old entries of the second block are gone.
    assert_eq!(shm.find(20, 500).unwrap(), None);
    assert_eq!(shm.io().bytes[32768 + 16384..65536], vec![0u8; 16384]);
    assert_eq!(shm.find(20, 7).unwrap(), Some(7));
}

#[test]
fn a_build_that_stops_never_leaves_a_wrong_header() {
    let wal = wal_of(60, |k| k % 13 + 1, 5);
    let mut done = mem();
    let want = done.build(&mut MemStorage::new(wal.clone()), PAGE).unwrap();
    let total = done.io().writes();
    for n in 0..=total {
        let mut shm = mem();
        shm.io().writes_left = Some(n);
        let result = shm.build(&mut MemStorage::new(wal.clone()), PAGE);
        shm.io().writes_left = None;
        assert_eq!(result.is_ok(), n >= total, "n {n}");
        // The header is not usable, or it is the final one.
        let seen = shm.read_header().unwrap();
        assert!(seen.is_none() || seen == Some(want), "n {n}: {seen:?}");
        // The next program builds again from the same file and gets the
        // same index.
        let again = shm.build(&mut MemStorage::new(wal.clone()), PAGE).unwrap();
        assert_eq!(again.last_frame, 60);
        assert_like_scan(&mut shm, &wal, &again, 15);
    }
}

// Damaged files.

/// Random bytes in the file: each call gives a result or an error, and
/// returns. A found frame is not after the last frame, and its page number
/// is the one that was asked for.
#[test]
fn random_bytes_give_a_result_or_an_error() {
    let mut results = (0, 0);
    for case in 0..2000u64 {
        let mut rng = Rng::from_seed(case + 1);
        let size = match rng.below(4) {
            0 => rng.below(200),
            1 => rng.below(40000),
            _ => 32768 * (1 + rng.below(3)) + rng.below(30),
        };
        let mut bytes: Vec<u8> = (0..size).map(|_| rng.next() as u8).collect();
        // Most files have hash tables with entries that fit their block and
        // small page numbers, so the search goes deeper.
        if rng.chance(70) {
            let density = rng.below(101);
            for block in 0..size.div_ceil(32768) {
                let room = if block == 0 { 4062 } else { 4096 };
                for slot in 0..8192 {
                    let at = block * 32768 + 16384 + 2 * slot;
                    if at + 2 <= size {
                        let on = rng.below(100) < density;
                        let entry = if on { 1 + rng.below(room) as u16 } else { 0 };
                        bytes[at..at + 2].copy_from_slice(&entry.to_ne_bytes());
                    }
                }
                let first = block * 32768 + if block == 0 { 136 } else { 0 };
                for at in (first..block * 32768 + 16384).step_by(4) {
                    if at + 4 <= size {
                        let page = 1 + rng.below(40) as u32;
                        bytes[at..at + 4].copy_from_slice(&page.to_ne_bytes());
                    }
                }
            }
        }
        let mut shm = WalShm::new(MemShm::with(bytes));
        let _ = shm.read_header_again(2);
        let last = [1, 2, 4062, 4063, 8159, 20000, u32::MAX][rng.below(7)];
        let last = if rng.chance(50) {
            last
        } else {
            rng.next() as u32 % 12000
        };
        let page = 1 + rng.below(45) as u32;
        match shm.find(last, page) {
            Ok(Some(frame)) => {
                results.0 += 1;
                assert!((1..=last).contains(&frame), "case {case}");
                assert_eq!(shm.page_at(frame).unwrap(), page, "case {case}");
            }
            Ok(None) => results.0 += 1,
            Err(_) => results.1 += 1,
        }
        let _ = shm.page_at(rng.next() as u32);
        let _ = shm.backfill();
        let _ = shm.read_mark(rng.below(5));
        // The writer functions run on the same bytes.
        if rng.chance(30) {
            let _ = shm.remove_after(rng.below(9000) as u32);
        }
        if rng.chance(30) {
            let _ = shm.add_frames(1 + rng.below(9000) as u32, &[rng.below(50) as u32 + 1; 20]);
        }
        let wal = wal_of(3, |k| k, 3);
        let _ = shm.build(&mut MemStorage::new(wal), PAGE);
    }
    // Both kinds of result happen.
    assert!(results.0 > 100 && results.1 > 100, "{results:?}");
}

// A file on disk.

#[test]
fn a_file_reads_zeros_past_its_end_and_never_gets_smaller() {
    let dir = TempDir::new("shm-file");
    let path = dir.file("a.db-shm");
    let mut file = ShmFile::open(&path).unwrap();
    assert_eq!(file.size().unwrap(), 0);
    let mut buf = [9u8; 8];
    file.read_at(100, &mut buf).unwrap();
    assert_eq!(buf, [0; 8]);
    file.write_at(10, &[1, 2, 3]).unwrap();
    // A read over the end gives the bytes of the file, and then zeros.
    let mut buf = [9u8; 8];
    file.read_at(11, &mut buf).unwrap();
    assert_eq!(buf, [2, 3, 0, 0, 0, 0, 0, 0]);
    file.grow(BLOCK).unwrap();
    assert_eq!(file.size().unwrap(), BLOCK);
    file.grow(100).unwrap();
    assert_eq!(file.size().unwrap(), BLOCK);
    let mut buf = [9u8; 3];
    file.read_at(10, &mut buf).unwrap();
    assert_eq!(buf, [1, 2, 3]);
    // A second handle of the file in this process sees the same bytes.
    let mut other = ShmFile::open(&path).unwrap();
    other.read_at(10, &mut buf).unwrap();
    assert_eq!(buf, [1, 2, 3]);
    // The default fence is a call that works.
    file.fence();
    // A folder cannot be opened.
    let err = ShmFile::open(dir.path()).err().unwrap();
    assert!(
        matches!(&err, Error::Io(m) if m.starts_with("cannot open ")),
        "{err:?}"
    );
}

#[test]
fn an_index_in_a_file_works_like_one_in_memory() {
    let dir = TempDir::new("shm-file-index");
    let path = dir.file("a.db-shm");
    let mut shm = WalShm::new(ShmFile::open(&path).unwrap());
    assert_eq!(shm.read_header().unwrap(), None);
    let wal = wal_of(4100, |k| k % 50 + 1, 6);
    let header = shm.build(&mut MemStorage::new(wal), PAGE).unwrap();
    assert_eq!(shm.read_header().unwrap(), Some(header));
    assert_eq!(shm.io().size().unwrap(), 2 * BLOCK);
    assert_eq!(shm.find(4100, 1).unwrap(), Some(4100));
    drop(shm);
    // The file keeps its size when a new handle opens it.
    let mut other = ShmFile::open(&path).unwrap();
    assert_eq!(other.size().unwrap(), 2 * BLOCK);
    // Shared and exclusive locks of one handle.
    other.lock(ShmByte::DMS, false).unwrap();
    other.lock(ShmByte::RECOVER, true).unwrap();
    other.unlock(ShmByte::RECOVER);
    other.unlock(ShmByte::DMS);
}

// The reference program.

/// The path of the `-shm` file of a database.
fn shm_path(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push("-shm");
    name.into()
}

/// The path of the WAL file of a database.
fn wal_path(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push("-wal");
    name.into()
}

/// A WAL database that `sqlite3` keeps open, so its WAL and its `-shm` file
/// stay. It writes `rows` rows of about 900 bytes in one transaction, so the
/// cache of the program spills many frames, and then it changes a third of
/// the rows in a second transaction, so the same page is in many frames.
fn big_wal(dir: &TempDir, rows: u32) -> (PathBuf, Sqlite3) {
    let db = dir.file("a.db");
    let mut other = Sqlite3::open(&db);
    let out = other.run(&format!(
        "PRAGMA journal_mode = wal; PRAGMA wal_autocheckpoint = 0; PRAGMA synchronous = off;\n\
         CREATE TABLE t(a INTEGER PRIMARY KEY, b);\n\
         WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < {rows})\n\
         INSERT INTO t SELECT x, randomblob(900) FROM c;\n\
         UPDATE t SET b = randomblob(900) WHERE a % 3 = 0;"
    ));
    assert!(out.starts_with("wal"), "{out}");
    (db, other)
}

#[test]
fn sqlite3_writes_a_wal_and_the_module_finds_the_frames_of_the_scan() {
    let dir = TempDir::new("shm-sqlite3-scan");
    let (db, other) = big_wal(&dir, 30000);
    let mut shm = WalShm::new(ShmFile::open(&shm_path(&db)).unwrap());
    let header = shm
        .read_header_again(3)
        .unwrap()
        .expect("a header of sqlite3");
    assert_eq!(header.page_size, 4096);
    let mut wal = FileStorage::side(&wal_path(&db));
    let scan = WalIndex::scan(&mut wal, 4096).unwrap();
    // More than two blocks: 4062 + 4096 = 8158 frames fill two.
    assert!(header.last_frame > 8158, "{}", header.last_frame);
    assert_eq!(header.last_frame, scan.frame_count(4096));
    assert_eq!(header.db_pages, scan.db_size());
    let pages = scan.pages();
    for (page, offset) in &pages {
        let frame = shm.find(header.last_frame, *page).unwrap();
        let frame = frame.expect("a frame");
        assert_eq!(wal_content_offset(frame, 4096), *offset, "page {page}");
    }
    // A page that the WAL does not have.
    let past = pages.last().unwrap().0 + 100;
    assert_eq!(shm.find(header.last_frame, past).unwrap(), None);
    // The same page is in many frames: there are more frames than pages.
    assert!(header.last_frame as usize > pages.len() + 100);
    drop(other);
}

#[test]
fn the_build_makes_the_index_that_sqlite3_makes() {
    let dir = TempDir::new("shm-sqlite3-same");
    let (db, other) = big_wal(&dir, 30000);
    let theirs = std::fs::read(shm_path(&db)).unwrap();
    let mut shm = WalShm::new(ShmFile::open(&dir.file("mine-shm")).unwrap());
    let mut wal = FileStorage::side(&wal_path(&db));
    let mine = shm.build(&mut wal, 4096).unwrap();
    let mut theirs_shm = WalShm::new(MemShm::with(theirs.clone()));
    let header = theirs_shm.read_header().unwrap().unwrap();
    // The same header, except the counter of the changes.
    assert_eq!(
        ShmHeader { change: 0, ..mine },
        ShmHeader {
            change: 0,
            ..header
        }
    );
    // The page numbers and the hash tables have the same bytes.
    let ours = std::fs::read(dir.file("mine-shm")).unwrap();
    assert_eq!(ours.len(), theirs.len());
    let blocks = (mine.last_frame as usize - 4062).div_ceil(4096) + 1;
    assert!(blocks >= 3, "{blocks}");
    for block in 0..blocks {
        let start = block * 32768;
        let first = start + if block == 0 { 136 } else { 0 };
        assert_eq!(ours[first..start + 16384], theirs[first..start + 16384]);
        assert_eq!(
            ours[start + 16384..start + 32768],
            theirs[start + 16384..start + 32768]
        );
    }
    drop(other);
}

#[test]
fn sqlite3_uses_the_index_of_the_module_and_does_not_build_its_own() {
    let dir = TempDir::new("shm-sqlite3-build");
    let (db, mut other) = big_wal(&dir, 3000);
    let sql = "SELECT count(*), sum(length(b)), sum(a) FROM t;\nPRAGMA integrity_check;";
    let want = other.run(sql);
    assert!(want.ends_with("ok\n"), "{want}");
    // A crash: the program has no time to close the database, so the WAL
    // and the `-shm` file stay.
    other.kill();

    let mut shm = WalShm::new(ShmFile::open(&shm_path(&db)).unwrap());
    // This program is not the first one: it holds the DMS byte shared. With
    // the recover byte held exclusive, no program can build the index.
    shm.io().lock(ShmByte::DMS, false).unwrap();
    shm.io().lock(ShmByte::RECOVER, true).unwrap();

    // Control: with no index, a program that needs one cannot get it, and it
    // gives an error. When the recover byte is free, the program builds the
    // index by itself and the same statements work. So the test sees a build.
    shm.invalidate().unwrap();
    assert_eq!(shm.read_header().unwrap(), None);
    let mut other = Sqlite3::open(&db);
    let out = other.run(sql);
    assert!(out.contains("database is locked"), "{out}");
    assert!(!out.contains("ok"), "{out}");
    drop(other);
    shm.io().unlock(ShmByte::RECOVER);
    let mut other = Sqlite3::open(&db);
    assert_eq!(other.run(sql), want);
    drop(other);
    assert!(shm.read_header().unwrap().is_some());
    shm.invalidate().unwrap();
    shm.io().lock(ShmByte::RECOVER, true).unwrap();

    // The module builds the index from the WAL file.
    let mut wal = FileStorage::side(&wal_path(&db));
    let built = shm.build(&mut wal, 4096).unwrap();
    assert!(built.last_frame > 100);
    let mut other = Sqlite3::open(&db);
    let out = other.run(sql);
    assert_eq!(out, want);
    // The header is the one that the module wrote: the program did not
    // change it, and it did not make a new one.
    assert_eq!(shm.read_header().unwrap(), Some(built));
    drop(other);
}

#[test]
fn the_locks_of_the_module_and_of_sqlite3_see_each_other() {
    let dir = TempDir::new("shm-sqlite3-locks");
    let db = dir.file("a.db");
    let mut other = Sqlite3::open(&db);
    other.run("PRAGMA journal_mode = wal; CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    let mut file = ShmFile::open(&shm_path(&db)).unwrap();
    let busy = |result: Result<()>| matches!(result, Err(Error::Busy(_)));
    let marks = ShmByte::READ_MARKS;

    // The program has the WAL open: it holds the DMS byte shared.
    assert!(busy(file.lock(ShmByte::DMS, true)));
    file.lock(ShmByte::DMS, false).unwrap();
    file.unlock(ShmByte::DMS);

    // A read transaction holds one read mark shared.
    other.run("BEGIN; SELECT count(*) FROM t;");
    let mut held = 0;
    for mark in marks {
        if busy(file.lock(mark, true)) {
            held += 1;
        } else {
            file.unlock(mark);
        }
    }
    assert_eq!(held, 1);
    other.run("COMMIT;");
    for mark in marks {
        file.lock(mark, true).unwrap();
        file.unlock(mark);
    }

    // The program writes: it holds the write byte. The module cannot take it.
    other.run("BEGIN IMMEDIATE;");
    assert!(busy(file.lock(ShmByte::WRITE, false)));
    assert!(busy(file.lock(ShmByte::WRITE, true)));
    other.run("COMMIT;");
    // The module holds the write byte: the program cannot write.
    file.lock(ShmByte::WRITE, true).unwrap();
    let out = other.run("INSERT INTO t VALUES (2);");
    assert!(out.contains("database is locked"), "{out}");
    file.unlock(ShmByte::WRITE);
    assert_eq!(other.run("INSERT INTO t VALUES (2);"), "");
    // The module holds a read mark and a program that reads still works.
    file.lock(marks[0], false).unwrap();
    assert_eq!(other.run("SELECT count(*) FROM t;"), "2\n");
    file.unlock(marks[0]);
}

#[test]
fn the_module_reads_the_index_while_sqlite3_commits() {
    let dir = TempDir::new("shm-sqlite3-live");
    let db = dir.file("a.db");
    let mut other = Sqlite3::open(&db);
    other.run(
        "PRAGMA journal_mode = wal; PRAGMA wal_autocheckpoint = 0; PRAGMA synchronous = off;\n\
         CREATE TABLE t(a, b);",
    );
    // The program commits until the reader saw enough different headers, so
    // the two work at the same time on a slow machine too.
    let script = "INSERT INTO t VALUES (1, hex(randomblob(40)));\n".repeat(500);
    let enough = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let (stop, flag) = (Arc::clone(&enough), Arc::clone(&done));
    let writer = std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            other.run(&script);
        }
        flag.store(true, Ordering::SeqCst);
        other
    });

    let mut shm = WalShm::new(ShmFile::open(&shm_path(&db)).unwrap());
    let wal = std::fs::File::open(wal_path(&db)).unwrap();
    // The page number in the frame header of the WAL file.
    let wal_page = |frame: u32| {
        let mut bytes = [0u8; 4];
        wal.read_exact_at(&mut bytes, 32 + u64::from(frame - 1) * (24 + 4096))
            .unwrap();
        u32::from_be_bytes(bytes)
    };
    let (mut different, mut last_seen) = (0, 0);
    let start = Instant::now();
    loop {
        let finished = done.load(Ordering::SeqCst);
        // An option has zero or one header: a header that is not stable is
        // not used.
        for header in shm.read_header().unwrap().into_iter() {
            assert_eq!(header.page_size, 4096);
            // The WAL is not checkpointed: it only grows.
            assert!(header.last_frame >= last_seen);
            different += u32::from(header.last_frame > last_seen);
            last_seen = header.last_frame;
            enough.store(different >= 200, Ordering::SeqCst);
            for frame in header.last_frame.saturating_sub(20).max(1)..=header.last_frame {
                let page = wal_page(frame);
                assert_eq!(shm.page_at(frame).unwrap(), page, "frame {frame}");
                // The newest frame of a page that is not after the last
                // frame is this one or a later one of the same page.
                let found = shm.find(header.last_frame, page).unwrap().unwrap();
                assert!(found >= frame && wal_page(found) == page);
            }
        }
        if finished {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(300), "too slow");
    }
    let other = writer.join().unwrap();
    assert!(different >= 200, "{different}");
    drop(other);
}
