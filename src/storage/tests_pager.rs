use super::file::{MemStorage, Storage};
use super::pager::Pager;
use crate::error::{Error, Result};
use crate::format::{Header, HEADER_SIZE};

fn header(page_size: u32, database_size: u32) -> Header {
    Header::new(page_size, database_size)
}

fn image(header: &Header, pages: u32) -> Vec<u8> {
    let size = header.page_size as usize;
    let mut bytes = Vec::new();
    for page in 1..=pages {
        bytes.extend(std::iter::repeat_n(page as u8, size));
    }
    bytes[..HEADER_SIZE].copy_from_slice(&header.to_bytes());
    bytes
}

fn pager(bytes: Vec<u8>) -> Result<Pager> {
    Pager::from_storage(Box::new(MemStorage::new(bytes)))
}

/// A pager on a database of `pages` pages of 512 bytes, and its storage.
fn open(pages: u32) -> (Pager, MemStorage) {
    let storage = MemStorage::new(image(&header(512, pages), pages));
    let pager = Pager::from_storage(Box::new(storage.clone())).unwrap();
    (pager, storage)
}

#[test]
fn pages_are_read_by_number() {
    let h = header(512, 3);
    let mut pager = pager(image(&h, 3)).unwrap();
    assert_eq!(pager.header(), &h);
    assert_eq!(pager.page_count(), 3);
    assert_eq!(pager.usable_size(), 512);
    let first = pager.read_page(1).unwrap();
    assert_eq!(first.len(), 512);
    assert_eq!(first[..HEADER_SIZE], h.to_bytes());
    assert_eq!(first[HEADER_SIZE..], [1u8; 412]);
    assert_eq!(pager.read_page(3).unwrap(), vec![3u8; 512]);
}

#[test]
fn the_largest_page_size_is_read() {
    let h = header(65536, 2);
    let mut pager = pager(image(&h, 2)).unwrap();
    assert_eq!(pager.read_page(2).unwrap(), vec![2u8; 65536]);
}

#[test]
fn a_page_number_out_of_range_is_an_error() {
    let mut pager = pager(image(&header(512, 2), 2)).unwrap();
    for number in [0, 3, u32::MAX] {
        let err = pager.read_page(number).unwrap_err();
        assert!(matches!(err, Error::Corrupt(_)), "{err}");
        let err = pager.write_page(number, vec![0; 512]).unwrap_err();
        assert!(matches!(err, Error::Corrupt(_)), "{err}");
    }
}

#[test]
fn the_file_size_gives_the_page_count_when_the_header_does_not() {
    let mut pager1 = pager(image(&header(512, 0), 4)).unwrap();
    assert_eq!(pager1.page_count(), 4);
    assert!(pager1.read_page(4).is_ok());
    let mut old = header(512, 2);
    old.version_valid_for = 0;
    assert_eq!(pager(image(&old, 4)).unwrap().page_count(), 4);
}

#[test]
fn a_truncated_file_is_corrupt() {
    let mut bytes = image(&header(512, 3), 3);
    bytes.truncate(512 * 2 + 100);
    let mut pager = pager(bytes).unwrap();
    assert!(pager.read_page(2).is_ok());
    let err = pager.read_page(3).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
    // The commit cannot read the old content of page 3 for the journal.
    pager.write_page(3, vec![0; 512]).unwrap();
    assert!(pager.commit().is_err());
    let err = pager.read_page(1).unwrap_err();
    assert!(matches!(err, Error::Io(_)), "{err}");
}

#[test]
fn a_short_or_foreign_file_is_not_a_database() {
    for bytes in [vec![0u8; 99], vec![b'x'; 4096]] {
        let err = pager(bytes).err().unwrap();
        assert!(matches!(err, Error::NotADatabase(_)), "{err}");
    }
}

struct Failing;

impl Storage for Failing {
    fn size(&mut self) -> Result<u64> {
        Err(Error::Io("no size".into()))
    }

    fn read_at(&mut self, _offset: u64, _buf: &mut [u8]) -> Result<()> {
        Err(Error::Io("no read".into()))
    }

    fn write_at(&mut self, _offset: u64, _bytes: &[u8]) -> Result<()> {
        Err(Error::Io("no write".into()))
    }

    fn set_size(&mut self, _size: u64) -> Result<()> {
        Err(Error::Io("no set_size".into()))
    }

    fn sync(&mut self) -> Result<()> {
        Err(Error::Io("no sync".into()))
    }
}

#[test]
fn a_storage_error_is_returned() {
    let err = Pager::from_storage(Box::new(Failing)).err().unwrap();
    assert_eq!(err, Error::Io("no size".into()));
    let storage = Box::new(MemStorage::new(image(&header(512, 1), 1)));
    let err = Pager::with_journal(storage, Box::new(Failing))
        .err()
        .unwrap();
    assert_eq!(err, Error::Io("no size".into()));
    assert!(Failing.read_at(0, &mut []).is_err());
    assert!(Failing.write_at(0, &[]).is_err());
    assert!(Failing.set_size(0).is_err());
    assert!(Failing.sync().is_err());
}

struct Huge(Vec<u8>);

impl Storage for Huge {
    fn size(&mut self) -> Result<u64> {
        Ok(512 * (u64::from(u32::MAX) + 1))
    }

    fn read_at(&mut self, _offset: u64, buf: &mut [u8]) -> Result<()> {
        buf.copy_from_slice(&self.0[..buf.len()]);
        Ok(())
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
fn more_pages_than_a_page_number_can_hold_is_corrupt() {
    let bytes = image(&header(512, 0), 1);
    let mut huge = Huge(bytes);
    assert!(huge.write_at(0, &[]).is_ok() && huge.set_size(0).is_ok() && huge.sync().is_ok());
    let err = Pager::from_storage(Box::new(huge)).err().unwrap();
    assert_eq!(err, Error::Corrupt("too many pages".into()));
}

#[test]
fn storage_with_no_bytes_is_an_empty_database() {
    let storage = MemStorage::default();
    let mut pager = Pager::from_storage(Box::new(storage.clone())).unwrap();
    assert_eq!(pager.page_count(), 1);
    assert_eq!(pager.header().page_size, 4096);
    let first = pager.read_page(1).unwrap();
    assert_eq!(first[..HEADER_SIZE], pager.header().to_bytes());
    // An empty leaf page of a table: its cell content starts at the end.
    assert_eq!(
        first[HEADER_SIZE..HEADER_SIZE + 8],
        [13, 0, 0, 0, 0, 16, 0, 0]
    );
    assert!(first[HEADER_SIZE + 8..].iter().all(|byte| *byte == 0));

    // A transaction with no change writes nothing.
    assert!(!pager.in_transaction());
    pager.commit().unwrap();
    pager.begin().unwrap();
    assert!(pager.in_transaction());
    pager.commit().unwrap();
    assert!(!pager.in_transaction());
    assert!(storage.bytes().is_empty());

    pager.change_schema_cookie().unwrap();
    pager.commit().unwrap();
    let bytes = storage.bytes();
    assert_eq!(bytes.len(), 4096);
    let written = Header::parse(&bytes[..HEADER_SIZE]).unwrap();
    assert_eq!(&written, pager.header());
    assert_eq!((written.schema_cookie, written.database_size), (1, 1));
    assert_eq!((written.change_counter, written.version_valid_for), (2, 2));
    assert_eq!(pager.read_page(1).unwrap(), bytes);
}

#[test]
fn a_transaction_is_dropped_or_made_permanent() {
    let (mut pager, storage) = open(3);
    let before = storage.bytes();
    pager.rollback();
    pager.write_page(2, vec![7; 512]).unwrap();
    let added = pager.allocate_page().unwrap();
    assert_eq!((added, pager.page_count()), (4, 4));
    assert_eq!(pager.read_page(2).unwrap(), vec![7; 512]);
    assert_eq!(pager.read_page(4).unwrap(), vec![0; 512]);
    pager.rollback();
    assert!(!pager.in_transaction());
    assert_eq!(pager.page_count(), 3);
    assert_eq!(pager.read_page(2).unwrap(), vec![2; 512]);
    assert_eq!(storage.bytes(), before);

    pager.write_page(2, vec![7; 512]).unwrap();
    assert_eq!(pager.allocate_page().unwrap(), 4);
    assert_eq!(pager.allocate_page().unwrap(), 5);
    pager.write_page(4, vec![9; 512]).unwrap();
    pager.commit().unwrap();
    let after = storage.bytes();
    assert_eq!(after.len(), 5 * 512);
    assert_eq!(after[512..1024], [7; 512]);
    assert_eq!(after[1024..1536], [3; 512]);
    assert_eq!(after[1536..2048], [9; 512]);
    assert_eq!(after[2048..], [0; 512]);
    let written = Header::parse(&after[..HEADER_SIZE]).unwrap();
    assert_eq!((written.database_size, written.change_counter), (5, 2));
    // A new pager on the same bytes reads the new pages.
    let mut again = Pager::from_storage(Box::new(storage)).unwrap();
    assert_eq!(again.page_count(), 5);
    assert_eq!(again.read_page(4).unwrap(), vec![9; 512]);
}

#[test]
fn a_page_of_a_wrong_size_is_not_written() {
    let (mut pager, _) = open(2);
    let err = pager.write_page(2, vec![0; 100]).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}

#[test]
fn a_database_that_rsqlite_cannot_keep_correct_is_not_changed() {
    let mut wal = header(512, 2);
    (wal.write_version, wal.read_version) = (2, 2);
    let mut auto_vacuum = header(512, 2);
    auto_vacuum.largest_root_page = 2;
    for header in [wal, auto_vacuum] {
        let mut pager = pager(image(&header, 2)).unwrap();
        assert!(pager.read_page(2).is_ok());
        let results = [
            pager.begin(),
            pager.write_page(2, vec![0; 512]),
            pager.change_schema_cookie(),
            pager.free_page(2),
            pager.allocate_page().map(|_| ()),
        ];
        for result in results {
            assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
        }
        assert!(!pager.in_transaction());
    }
}

#[test]
fn a_database_without_a_schema_gets_the_schema_format() {
    let mut empty = header(512, 1);
    empty.schema_format = 0;
    let mut pager = pager(image(&empty, 1)).unwrap();
    pager.change_schema_cookie().unwrap();
    let cookie = empty.schema_cookie + 1;
    let header = pager.header();
    assert_eq!((header.schema_format, header.schema_cookie), (4, cookie));
    let mut utf16 = self::header(512, 1);
    utf16.text_encoding = crate::format::TextEncoding::Utf16Be;
    let mut pager = self::pager(image(&utf16, 1)).unwrap();
    assert!(matches!(pager.begin(), Err(Error::Unsupported(_))));
}

#[test]
fn free_pages_are_used_again() {
    let (mut pager, storage) = open(4);
    pager.free_page(3).unwrap();
    pager.free_page(4).unwrap();
    pager.commit().unwrap();
    let h = pager.header().clone();
    assert_eq!((h.first_freelist_trunk, h.freelist_pages), (3, 2));
    // Page 3 is a trunk page with one leaf page, page 4.
    assert_eq!(
        storage.bytes()[1024..1036],
        [0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 4]
    );

    assert_eq!(pager.allocate_page().unwrap(), 4);
    assert_eq!(pager.header().freelist_pages, 1);
    assert_eq!(pager.allocate_page().unwrap(), 3);
    let h = pager.header().clone();
    assert_eq!((h.first_freelist_trunk, h.freelist_pages), (0, 0));
    assert_eq!(pager.allocate_page().unwrap(), 5);
    for number in [0, 1, 6] {
        let err = pager.free_page(number).unwrap_err();
        assert!(matches!(err, Error::Corrupt(_)), "{err}");
    }
}

#[test]
fn a_full_trunk_page_gets_a_new_trunk_page() {
    // A trunk page of 512 bytes takes 120 leaf pages.
    let (mut pager, _) = open(130);
    for number in 2..=124 {
        pager.free_page(number).unwrap();
    }
    pager.commit().unwrap();
    let h = pager.header().clone();
    assert_eq!((h.first_freelist_trunk, h.freelist_pages), (123, 123));
    let trunk = pager.read_page(123).unwrap();
    assert_eq!(trunk[..12], [0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 124]);
    assert_eq!(pager.read_page(2).unwrap()[4..8], [0, 0, 0, 120]);

    let mut pages: Vec<u32> = (0..123).map(|_| pager.allocate_page().unwrap()).collect();
    assert_eq!(pages[..3], [124, 123, 122]);
    pages.sort();
    assert_eq!(pages, (2..=124).collect::<Vec<u32>>());
    assert_eq!(pager.header().freelist_pages, 0);
    assert_eq!(pager.allocate_page().unwrap(), 131);
}

#[test]
fn a_cut_file_gets_no_change() {
    // Fault of the fuzz target `open`: a header of 1.9 million pages in a
    // file of 6 KB made the commit write a file of 1.9 GB.
    let mut bytes = image(&header(512, 3), 3);
    bytes.truncate(512 * 2);
    let mut pager = self::pager(bytes).unwrap();
    // A read is fine; a change is not.
    assert!(pager.read_page(2).is_ok());
    let err = pager.begin().unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
    let mut huge = image(&header(512, 2), 2);
    huge[28..32].copy_from_slice(&1_900_000u32.to_be_bytes());
    let storage = MemStorage::new(huge);
    let mut pager = Pager::from_storage(Box::new(storage.clone())).unwrap();
    let err = pager.allocate_page().unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
    assert_eq!(storage.bytes().len(), 1024);
}

#[test]
fn a_free_page_count_over_the_file_size_is_corrupt() {
    // Fault of the fuzz target `open`: a count of u32::MAX in the header
    // made `free_page` overflow the count.
    for count in [u32::MAX, 3, 2] {
        let (mut pager, _) = open(3);
        pager.begin().unwrap();
        pager.header.freelist_pages = count;
        let err = pager.free_page(3).unwrap_err();
        assert!(matches!(err, Error::Corrupt(_)), "{count}: {err}");
    }
    // The count that a file can have is not refused: page 2 is free, page 3
    // is the page to free.
    let (mut pager, _) = open(3);
    pager.free_page(2).unwrap();
    pager.free_page(3).unwrap();
    assert_eq!(pager.header().freelist_pages, 2);
}

#[test]
fn a_damaged_list_of_free_pages_is_corrupt() {
    for (count, leaf) in [(200u32, 3u32), (1, 9), (1, 1)] {
        let (mut pager, _) = open(3);
        pager.begin().unwrap();
        pager.header.first_freelist_trunk = 2;
        let mut trunk = vec![0u8; 512];
        trunk[4..8].copy_from_slice(&count.to_be_bytes());
        trunk[8..12].copy_from_slice(&leaf.to_be_bytes());
        pager.write_page(2, trunk).unwrap();
        let err = pager.allocate_page().unwrap_err();
        assert!(matches!(err, Error::Corrupt(_)), "{err}");
    }
}

#[test]
fn a_transaction_first_puts_back_a_journal_that_another_process_left() {
    let storage = MemStorage::new(image(&header(512, 3), 3));
    let journal = MemStorage::default();
    let mut pager =
        Pager::with_journal(Box::new(storage.clone()), Box::new(journal.clone())).unwrap();
    // Another process changed page 2 and stopped before the end.
    let original = (2, pager.read_page(2).unwrap());
    super::journal::write_journal(&mut journal.clone(), 1, 3, 512, &[original]).unwrap();
    storage.clone().write_at(512, &[0xee; 512]).unwrap();
    assert_eq!(pager.read_page(2).unwrap(), vec![0xee; 512]);
    pager.begin().unwrap();
    assert_eq!(pager.read_page(2).unwrap(), vec![2; 512]);
    assert!(journal.bytes().is_empty());
}

#[test]
fn an_open_puts_back_a_journal_and_ignores_a_wal_file_that_is_not_valid() {
    let storage = MemStorage::new(image(&header(512, 3), 3));
    let journal = MemStorage::default();
    let original = (2, vec![2u8; 512]);
    super::journal::write_journal(&mut journal.clone(), 1, 3, 512, &[original]).unwrap();
    storage.clone().write_at(512, &[0xee; 512]).unwrap();
    let mut pager = Pager::with_journal(Box::new(storage), Box::new(journal.clone())).unwrap();
    assert_eq!(pager.read_page(2).unwrap(), vec![2; 512]);
    assert!(journal.bytes().is_empty());

    let dir = std::env::temp_dir().join(format!("rsqlite-{}-pager-wal", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A WAL file of 6 bytes has no header, so it has no frames.
    std::fs::write(dir.join("a.db-wal"), b"frames").unwrap();
    assert!(Pager::open(dir.join("a.db")).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pages_read_counts_page_reads() {
    let (mut pager, _) = open(3);
    assert_eq!(pager.pages_read(), 0);
    pager.read_page(1).unwrap();
    pager.read_page(2).unwrap();
    assert_eq!(pager.pages_read(), 2);
    assert!(pager.read_page(99).is_err());
    assert_eq!(pager.pages_read(), 2);
}

#[test]
fn restart_pages_forgets_the_pages_and_a_rollback_gets_them_back() {
    let (mut pager, _storage) = open(5);
    pager.begin_statement().unwrap();
    pager.write_page(3, vec![9; 512]).unwrap();
    pager.restart_pages().unwrap();
    assert_eq!(pager.page_count(), 1);
    assert_eq!(pager.allocate_page().unwrap(), 2);
    pager.end_statement(false);
    assert_eq!(pager.page_count(), 5);
    assert_eq!(pager.read_page(3).unwrap(), vec![3; 512]);
    assert_eq!(pager.read_page(5).unwrap(), vec![5; 512]);
}

/// A storage whose `sync` fails: a crash after the file was cut.
#[derive(Clone)]
struct FailSync(MemStorage);

impl Storage for FailSync {
    fn size(&mut self) -> Result<u64> {
        self.0.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.0.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        self.0.write_at(offset, bytes)
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        self.0.set_size(size)
    }

    fn sync(&mut self) -> Result<()> {
        Err(Error::Io("sync".into()))
    }
}

#[test]
fn a_commit_that_cuts_the_file_is_journaled_and_cuts_the_file() {
    let (mut pager, storage) = open(5);
    let before = storage.bytes();
    pager.begin().unwrap();
    pager.restart_pages().unwrap();
    let page = pager.read_page(1).unwrap();
    pager.write_page(1, page).unwrap();
    pager.commit().unwrap();
    assert_eq!(storage.bytes().len(), 512);
    assert_eq!(
        Header::parse(&storage.bytes()[..100])
            .unwrap()
            .database_size,
        1
    );

    // A crash after the cut: the journal puts the old pages back.
    let storage = MemStorage::new(before.clone());
    let journal = MemStorage::default();
    let mut pager = Pager::with_journal(
        Box::new(FailSync(storage.clone())),
        Box::new(journal.clone()),
    )
    .unwrap();
    pager.begin().unwrap();
    pager.restart_pages().unwrap();
    let page = pager.read_page(1).unwrap();
    pager.write_page(1, page).unwrap();
    assert!(pager.commit().is_err());
    let _pager = Pager::with_journal(Box::new(storage.clone()), Box::new(journal.clone())).unwrap();
    assert_eq!(storage.bytes(), before);
}

const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

/// A hot journal of 512-byte pages with one record: page 2 held `page`
/// before the transaction. It names the master journal `master`.
fn journal_with_master(page: &[u8], initial_pages: u32, master: &str) -> Vec<u8> {
    let mut bytes = vec![0u8; 512];
    bytes[..8].copy_from_slice(&JOURNAL_MAGIC);
    for (at, field) in [(8, 1), (12, 0), (16, initial_pages), (20, 512), (24, 512)] {
        bytes[at..at + 4].copy_from_slice(&u32::to_be_bytes(field));
    }
    bytes.extend_from_slice(&2u32.to_be_bytes());
    bytes.extend_from_slice(page);
    // The checksum with the nonce 0: the bytes at 512 - 200 and 512 - 400.
    let sum = u32::from(page[312]) + u32::from(page[112]);
    bytes.extend_from_slice(&sum.to_be_bytes());
    bytes.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    bytes.extend_from_slice(master.as_bytes());
    bytes.extend_from_slice(&(master.len() as u32).to_be_bytes());
    let sum: u32 = master.bytes().map(u32::from).sum();
    bytes.extend_from_slice(&sum.to_be_bytes());
    bytes.extend_from_slice(&JOURNAL_MAGIC);
    bytes
}

#[test]
fn a_storage_pager_takes_every_master_journal_as_there() {
    let old = image(&header(512, 3), 3);
    let mut changed = old.clone();
    changed[512..1024].fill(0xaa);
    let storage = MemStorage::new(changed);
    let journal = MemStorage::new(journal_with_master(
        &old[512..1024],
        3,
        "no-such.db-mj0123459AB",
    ));
    let mut pager =
        Pager::with_journal(Box::new(storage.clone()), Box::new(journal.clone())).unwrap();
    assert_eq!(pager.read_page(2).unwrap(), vec![2u8; 512]);
    assert_eq!(storage.bytes(), old);
    assert_eq!(journal.bytes().len(), 0);
}

#[test]
fn a_file_pager_asks_the_file_system_for_the_master_journal() {
    let dir = std::env::temp_dir().join(format!("rsqlite-{}-master-exists", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let old = image(&header(512, 3), 3);
    let mut changed = old.clone();
    changed[512..1024].fill(0xaa);
    let master = dir.join("a.db-mj0123459AB");
    let journal = dir.join("a.db-journal");
    let name = master.to_str().unwrap();
    let journal_bytes = journal_with_master(&old[512..1024], 3, name);

    // The master journal is missing: the journal is removed, and the pages stay.
    std::fs::write(dir.join("a.db"), &changed).unwrap();
    std::fs::write(&journal, &journal_bytes).unwrap();
    Pager::open(dir.join("a.db")).unwrap();
    assert!(!journal.exists());
    assert_eq!(std::fs::read(dir.join("a.db")).unwrap(), changed);

    // The master journal is there: the old page is put back.
    std::fs::write(&master, b"x").unwrap();
    std::fs::write(&journal, &journal_bytes).unwrap();
    Pager::open(dir.join("a.db")).unwrap();
    assert!(!journal.exists());
    assert_eq!(std::fs::read(dir.join("a.db")).unwrap(), old);
    std::fs::remove_dir_all(&dir).unwrap();
}
