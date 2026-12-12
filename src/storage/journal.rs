//! The rollback journal: the pages of a database as they were before a
//! transaction. The format is the format of the SQLite rollback journal, so
//! SQLite can put back a transaction that rsqlite did not complete, and
//! rsqlite can do the same for SQLite.

use super::file::Storage;
use crate::error::Result;

/// The first bytes of a journal header.
const MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

/// The size of the header in a journal that rsqlite writes.
const SECTOR: u32 = 512;

/// The number of bytes of a header that have a meaning.
const HEADER_FIELDS: usize = 28;

/// The checksum of one page in a journal: the sum of each 200th byte.
fn checksum(nonce: u32, page: &[u8]) -> u32 {
    let mut sum = nonce;
    let mut index = page.len();
    while index > 200 {
        index -= 200;
        sum = sum.wrapping_add(u32::from(page[index]));
    }
    sum
}

/// Write a journal with the pages in `originals` and make it safe from a
/// loss of power. `initial_pages` is the size of the database before the
/// transaction.
pub(crate) fn write_journal(
    journal: &mut dyn Storage,
    nonce: u32,
    initial_pages: u32,
    page_size: u32,
    originals: &[(u32, Vec<u8>)],
) -> Result<()> {
    let mut bytes = vec![0u8; SECTOR as usize];
    bytes[..8].copy_from_slice(&MAGIC);
    // The number of records stays 0 until the records are safe. A journal
    // with the number 0 changes nothing when it is put back.
    for (index, field) in [nonce, initial_pages, SECTOR, page_size].iter().enumerate() {
        bytes[12 + 4 * index..16 + 4 * index].copy_from_slice(&field.to_be_bytes());
    }
    for (number, page) in originals {
        bytes.extend_from_slice(&number.to_be_bytes());
        bytes.extend_from_slice(page);
        bytes.extend_from_slice(&checksum(nonce, page).to_be_bytes());
    }
    journal.set_size(0)?;
    journal.write_at(0, &bytes)?;
    journal.sync()?;
    journal.write_at(8, &(originals.len() as u32).to_be_bytes())?;
    journal.sync()
}

/// The longest name of a master journal, in bytes (found with the reference
/// program: a name of 513 bytes is not taken).
const MASTER_NAME_MAX: u32 = 512;

/// The length of the end of a master name: `-mj`, then 9 characters.
const MASTER_NAME_END: usize = 12;

/// True when `name` has the form of a name that the reference program makes
/// for a master journal. Found with the reference program (a name in another
/// form leaves the journal as a normal journal, and the pages are put back):
/// - the length is from 12 to 512 bytes;
/// - each byte is an ASCII character, and none is 0;
/// - the name ends with `-mj`, then 6 hexadecimal digits, the digit `9`, and
///   2 hexadecimal digits (a letter in either case);
/// - what stands before that end is free.
fn is_master_name(name: &[u8]) -> bool {
    let tail = &name[name.len().saturating_sub(MASTER_NAME_END)..];
    (MASTER_NAME_END..=MASTER_NAME_MAX as usize).contains(&name.len())
        && name.iter().all(|byte| (1..=127).contains(byte))
        && tail.starts_with(b"-mj")
        && tail[3..9].iter().all(u8::is_ascii_hexdigit)
        && tail[9] == b'9'
        && tail[10..].iter().all(u8::is_ascii_hexdigit)
}

/// The master journal that the end of a journal names, with the number of
/// bytes of the tail that holds the name. The tail is `len + 20` bytes: 4
/// bytes of any value, the name, its length, its checksum (the wrapping sum
/// of the name bytes) and the magic. The numbers are big-endian. `None` when
/// the journal has no valid tail, and when the name has not the form of
/// [`is_master_name`]: then the journal is a normal journal.
pub(crate) fn master_name(journal: &mut dyn Storage, size: u64) -> Result<Option<(String, u64)>> {
    if size < 28 {
        return Ok(None);
    }
    let mut end = [0u8; 8];
    journal.read_at(size - 8, &mut end)?;
    if end != MAGIC {
        return Ok(None);
    }
    let mut fields = [0u8; 8];
    journal.read_at(size - 16, &mut fields)?;
    let len = u32::from_be_bytes([fields[0], fields[1], fields[2], fields[3]]);
    let sum = u32::from_be_bytes([fields[4], fields[5], fields[6], fields[7]]);
    let sizes = MASTER_NAME_END as u32..=MASTER_NAME_MAX;
    if !sizes.contains(&len) || u64::from(len) + 20 > size {
        return Ok(None);
    }
    let mut name = vec![0u8; len as usize];
    journal.read_at(size - 16 - u64::from(len), &mut name)?;
    if name
        .iter()
        .fold(0u32, |total, byte| total.wrapping_add(u32::from(*byte)))
        != sum
    {
        return Ok(None);
    }
    if !is_master_name(&name) {
        return Ok(None);
    }
    Ok(String::from_utf8(name)
        .ok()
        .map(|name| (name, u64::from(len) + 20)))
}

/// Put back the pages of the journal into the database, then empty the
/// journal. A journal that does not start with a correct header changes
/// nothing. A journal that names a master journal is put back only when
/// `master_exists` says that the master journal exists. Otherwise the
/// transaction was committed, and the journal is only removed.
pub(crate) fn roll_back(
    db: &mut dyn Storage,
    journal: &mut dyn Storage,
    master_exists: &dyn Fn(&str) -> bool,
) -> Result<()> {
    let mut size = journal.size()?;
    if let Some((name, tail)) = master_name(journal, size)? {
        if !master_exists(&name) {
            return journal.set_size(0);
        }
        size -= tail;
    }
    let mut offset = 0u64;
    'segments: while offset + HEADER_FIELDS as u64 <= size {
        let mut head = [0u8; HEADER_FIELDS];
        journal.read_at(offset, &mut head)?;
        let field =
            |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let (count, nonce, initial_pages, sector, page_size) =
            (field(8), field(12), field(16), field(20), field(24));
        let is_size = |n: u32, min: u32| n.is_power_of_two() && (min..=65536).contains(&n);
        if head[..8] != MAGIC || !is_size(sector, 32) || !is_size(page_size, 512) {
            break;
        }
        // A header that is shorter than its sector is not a whole header.
        // It does not change the database, also when it says "no pages".
        if offset + u64::from(sector) > size {
            break;
        }
        let page_bytes = u64::from(page_size);
        if offset == 0 {
            db.set_size(u64::from(initial_pages) * page_bytes)?;
        }
        let record = page_bytes + 8;
        let mut at = offset + u64::from(sector);
        // The count `0xffffffff` means: all the records to the end.
        let count = match count {
            u32::MAX => size.saturating_sub(at) / record,
            count => u64::from(count),
        };
        for _ in 0..count {
            if at + record > size {
                break 'segments;
            }
            let mut bytes = vec![0u8; record as usize];
            journal.read_at(at, &mut bytes)?;
            let (number, rest) = bytes.split_at(4);
            let (page, sum) = rest.split_at(page_size as usize);
            let number = u32::from_be_bytes([number[0], number[1], number[2], number[3]]);
            if number == 0 || sum != checksum(nonce, page).to_be_bytes() {
                break 'segments;
            }
            db.write_at(u64::from(number - 1) * page_bytes, page)?;
            at += record;
        }
        offset = at.next_multiple_of(u64::from(sector));
    }
    db.sync()?;
    journal.set_size(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::MemStorage;

    #[test]
    fn the_checksum_is_the_sum_of_each_200th_byte() {
        // SQLite adds the bytes at `size - 200`, `size - 400`, and so on,
        // while the index is larger than 0.
        let mut page = vec![0u8; 1024];
        for index in [824, 624, 424, 224, 24] {
            page[index] = 3;
        }
        page[0] = 100;
        page[1023] = 100;
        assert_eq!(checksum(7, &page), 7 + 15);
        let mut small = vec![0u8; 600];
        (small[0], small[200], small[400]) = (9, 2, 5);
        assert_eq!(checksum(u32::MAX, &small), 6);
    }

    fn page(fill: u8) -> Vec<u8> {
        vec![fill; 512]
    }

    fn database(fills: &[u8]) -> MemStorage {
        MemStorage::new(fills.iter().flat_map(|fill| page(*fill)).collect())
    }

    #[test]
    fn a_journal_puts_the_pages_back() {
        let mut journal = MemStorage::default();
        let originals = [(1, page(1)), (3, page(3))];
        write_journal(&mut journal, 99, 3, 512, &originals).unwrap();
        assert_eq!(journal.bytes().len(), 512 + 2 * 520);
        // The transaction changed pages 1 and 3 and added page 4.
        let mut db = database(&[8, 2, 9, 4]);
        roll_back(&mut db, &mut journal, &|_| true).unwrap();
        assert_eq!(db.bytes(), database(&[1, 2, 3]).bytes());
        assert!(journal.bytes().is_empty());
    }

    #[test]
    fn a_journal_without_a_record_count_changes_nothing() {
        let mut journal = MemStorage::default();
        write_journal(&mut journal, 5, 2, 512, &[(1, page(1))]).unwrap();
        // The loss of power came before the count was written.
        journal.write_at(8, &[0; 4]).unwrap();
        let mut db = database(&[1, 2]);
        roll_back(&mut db, &mut journal, &|_| true).unwrap();
        assert_eq!(db.bytes(), database(&[1, 2]).bytes());
        assert!(journal.bytes().is_empty());
    }

    #[test]
    fn a_damaged_record_stops_the_work() {
        let originals = [(1, page(1)), (2, page(2)), (3, page(3))];
        let changed = [7, 8, 9];
        // A wrong byte in record 2, a page number 0, and a short file.
        for damage in 0..3 {
            let mut journal = MemStorage::default();
            write_journal(&mut journal, 5, 3, 512, &originals).unwrap();
            match damage {
                0 => journal.write_at(512 + 520 + 4 + 312, &[0xff]).unwrap(),
                1 => journal.write_at(512 + 520, &[0; 4]).unwrap(),
                _ => journal.set_size(512 + 520 + 100).unwrap(),
            }
            let mut db = database(&changed);
            roll_back(&mut db, &mut journal, &|_| true).unwrap();
            assert_eq!(db.bytes(), database(&[1, 8, 9]).bytes(), "{damage}");
        }
    }

    #[test]
    fn a_journal_with_a_header_shorter_than_its_sector_changes_nothing() {
        // The header says that the database had no page. Without the whole
        // header, the journal must not cut the database to nothing.
        for cut in [1, 60, 484] {
            let mut journal = MemStorage::default();
            write_journal(&mut journal, 5, 0, 512, &[]).unwrap();
            let size = journal.size().unwrap();
            journal.set_size(size - cut).unwrap();
            let mut db = database(&[7, 8]);
            roll_back(&mut db, &mut journal, &|_| true).unwrap();
            assert_eq!(db.bytes(), database(&[7, 8]).bytes(), "{cut}");
            assert!(journal.bytes().is_empty());
        }
    }

    #[test]
    fn a_file_that_is_not_a_journal_changes_nothing() {
        let mut good = MemStorage::default();
        write_journal(&mut good, 5, 1, 512, &[(1, page(1))]).unwrap();
        // A wrong first byte, a wrong sector size, a wrong page size and a
        // file that is too short for a header.
        for damage in 0..4 {
            let mut bytes = good.bytes();
            match damage {
                0 => bytes[0] = 0,
                1 => bytes[20..24].copy_from_slice(&[0, 0, 0, 3]),
                2 => bytes[24..28].copy_from_slice(&[0, 0, 1, 0]),
                _ => bytes.truncate(20),
            }
            let mut journal = MemStorage::new(bytes);
            let mut db = database(&[7, 8]);
            roll_back(&mut db, &mut journal, &|_| true).unwrap();
            assert_eq!(db.bytes(), database(&[7, 8]).bytes());
            assert!(journal.bytes().is_empty());
        }
    }

    #[test]
    fn a_journal_with_two_segments_and_an_open_count() {
        // SQLite writes a new header after it syncs the journal in the
        // middle of a transaction. The count `0xffffffff` takes all records.
        let mut first = MemStorage::default();
        write_journal(&mut first, 5, 3, 512, &[(1, page(1))]).unwrap();
        let mut second = MemStorage::default();
        write_journal(&mut second, 6, 3, 512, &[(2, page(2)), (3, page(3))]).unwrap();
        second.write_at(8, &[0xff; 4]).unwrap();
        let mut bytes = first.bytes();
        bytes.resize(2 * 512 + 512, 0);
        bytes.extend(second.bytes());
        let mut journal = MemStorage::new(bytes);
        let mut db = database(&[7, 8, 9, 9]);
        roll_back(&mut db, &mut journal, &|_| true).unwrap();
        assert_eq!(db.bytes(), database(&[1, 2, 3]).bytes());
    }

    /// Append a master pointer: 4 bytes of any value, the name, its length
    /// and its checksum (big-endian), then the magic.
    fn with_tail(mut journal: MemStorage, name: &[u8], len: u32, sum: u32) -> MemStorage {
        let mut tail = vec![0xde, 0xad, 0xbe, 0xef];
        tail.extend_from_slice(name);
        tail.extend_from_slice(&len.to_be_bytes());
        tail.extend_from_slice(&sum.to_be_bytes());
        tail.extend_from_slice(&MAGIC);
        let size = journal.size().unwrap();
        journal.write_at(size, &tail).unwrap();
        journal
    }

    fn with_master(journal: MemStorage, name: &str) -> MemStorage {
        let sum = name.bytes().map(u32::from).sum::<u32>();
        with_tail(journal, name.as_bytes(), name.len() as u32, sum)
    }

    fn written_journal(master: &str) -> MemStorage {
        let mut journal = MemStorage::default();
        write_journal(&mut journal, 99, 3, 512, &[(1, page(1)), (3, page(3))]).unwrap();
        with_master(journal, master)
    }

    #[test]
    fn a_journal_with_a_missing_master_changes_nothing() {
        let mut journal = written_journal("/m/a.db-mj0123459AB");
        let mut db = database(&[8, 2, 9, 4]);
        roll_back(&mut db, &mut journal, &|_| false).unwrap();
        assert_eq!(db.bytes(), database(&[8, 2, 9, 4]).bytes());
        assert!(journal.bytes().is_empty());
    }

    #[test]
    fn a_journal_with_an_existing_master_puts_the_pages_back() {
        let mut journal = written_journal("/m/a.db-mj0123459AB");
        let mut db = database(&[8, 2, 9, 4]);
        roll_back(&mut db, &mut journal, &|name| name == "/m/a.db-mj0123459AB").unwrap();
        assert_eq!(db.bytes(), database(&[1, 2, 3]).bytes());
        assert!(journal.bytes().is_empty());
    }

    #[test]
    fn an_open_count_does_not_read_the_master_tail_as_a_record() {
        let mut journal = MemStorage::default();
        write_journal(&mut journal, 99, 3, 512, &[(1, page(1)), (3, page(3))]).unwrap();
        journal.write_at(8, &[0xff; 4]).unwrap();
        let mut journal = with_master(journal, "/m/a.db-mj0123459AB");
        let mut db = database(&[8, 2, 9, 4]);
        roll_back(&mut db, &mut journal, &|_| true).unwrap();
        assert_eq!(db.bytes(), database(&[1, 2, 3]).bytes());
    }

    #[test]
    fn a_damaged_master_tail_is_not_a_master() {
        let plain = || {
            let mut journal = MemStorage::default();
            write_journal(&mut journal, 99, 3, 512, &[(1, page(1)), (3, page(3))]).unwrap();
            journal
        };
        let flip = |journal: &mut MemStorage, at: u64| {
            let mut byte = [0u8];
            journal.read_at(at, &mut byte).unwrap();
            journal.write_at(at, &[byte[0] ^ 0xff]).unwrap();
        };
        let none = |mut journal: MemStorage, what: &str| {
            let size = journal.size().unwrap();
            assert_eq!(master_name(&mut journal, size).unwrap(), None, "{what}");
        };

        let mut journal = with_master(plain(), "/m/a.db-mj0123459AB");
        let size = journal.size().unwrap();
        assert_eq!(
            master_name(&mut journal, size).unwrap(),
            Some((
                "/m/a.db-mj0123459AB".to_string(),
                ("/m/a.db-mj0123459AB".len() as u64) + 20
            ))
        );

        let mut journal = with_master(plain(), "/m/a.db-mj0123459AB");
        let size = journal.size().unwrap();
        flip(&mut journal, size - 9);
        none(journal, "checksum");

        let mut journal = with_master(plain(), "/m/a.db-mj0123459AB");
        let size = journal.size().unwrap();
        flip(&mut journal, size - 1);
        none(journal, "magic");

        let mut journal = with_master(plain(), "/m/a.db-mj0123459AB");
        let size = journal.size().unwrap();
        journal
            .write_at(size - 16, &0x7fff_ffffu32.to_be_bytes())
            .unwrap();
        none(journal, "length longer than the file");

        none(with_master(plain(), ""), "length 0");
        none(with_tail(plain(), &[0xff, 0xfe], 2, 509), "not UTF-8");
        none(MemStorage::new(vec![0; 20]), "shorter than a header");
    }
}
