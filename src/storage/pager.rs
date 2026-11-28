//! The page reader: it gives the bytes of page N of a database.

use super::file::{FileStorage, Storage};
use crate::error::{Error, Result};
use crate::format::{Header, HEADER_SIZE};
use std::path::Path;

/// Read access to the pages of one database.
pub struct Pager {
    storage: Box<dyn Storage>,
    header: Header,
    page_count: u32,
}

impl Pager {
    /// Open the database file at `path`.
    ///
    /// A database in WAL mode opens when its `-wal` file is absent or empty.
    /// In other cases the result is [`Error::Unsupported`], because the WAL
    /// file can hold pages that are newer than the database file.
    pub fn open(path: impl AsRef<Path>) -> Result<Pager> {
        let path = path.as_ref();
        let storage = FileStorage::open(path)?;
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        if std::fs::metadata(&wal).is_ok_and(|m| m.len() > 0) {
            return Err(Error::Unsupported(
                "the database has a write-ahead log (WAL) file that is not empty".into(),
            ));
        }
        Pager::from_storage(Box::new(storage))
    }

    /// Read a database from `storage`.
    pub fn from_storage(mut storage: Box<dyn Storage>) -> Result<Pager> {
        let size = storage.size()?;
        let mut first = vec![0u8; HEADER_SIZE.min(size as usize)];
        storage.read_at(0, &mut first)?;
        let header = Header::parse(&first)?;
        let in_file = size / u64::from(header.page_size);
        // The size in the header is valid only when the last writer knew the
        // field. An older writer changes the counter and not the size.
        let header_is_valid =
            header.database_size > 0 && header.version_valid_for == header.change_counter;
        let page_count = if header_is_valid {
            header.database_size
        } else {
            u32::try_from(in_file).map_err(|_| Error::Corrupt("too many pages".into()))?
        };
        Ok(Pager {
            storage,
            header,
            page_count,
        })
    }

    /// The database header, as it was at open.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The number of pages in the database.
    pub fn page_count(&self) -> u32 {
        self.page_count
    }

    /// The bytes of page `number`. The first page has the number 1.
    pub fn read_page(&mut self, number: u32) -> Result<Vec<u8>> {
        if number == 0 || number > self.page_count {
            return Err(Error::Corrupt(format!(
                "page {number} is out of range, the database has {} pages",
                self.page_count
            )));
        }
        let size = u64::from(self.header.page_size);
        let mut page = vec![0u8; self.header.page_size as usize];
        self.storage
            .read_at(u64::from(number - 1) * size, &mut page)
            .map_err(|e| Error::Corrupt(format!("cannot read page {number}: {e}")))?;
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::TextEncoding;
    use crate::storage::MemStorage;

    fn header(page_size: u32, database_size: u32) -> Header {
        Header {
            page_size,
            write_version: 1,
            read_version: 1,
            reserved_space: 0,
            max_payload_fraction: 64,
            min_payload_fraction: 32,
            leaf_payload_fraction: 32,
            change_counter: 1,
            database_size,
            first_freelist_trunk: 0,
            freelist_pages: 0,
            schema_cookie: 0,
            schema_format: 4,
            default_cache_size: 0,
            largest_root_page: 0,
            text_encoding: TextEncoding::Utf8,
            user_version: 0,
            incremental_vacuum: 0,
            application_id: 0,
            version_valid_for: 1,
            sqlite_version: 3_054_001,
        }
    }

    /// A database of `pages` pages. Each byte after the header holds the
    /// number of its page.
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

    #[test]
    fn pages_are_read_by_number() {
        let h = header(512, 3);
        let mut pager = pager(image(&h, 3)).unwrap();
        assert_eq!(pager.header(), &h);
        assert_eq!(pager.page_count(), 3);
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
        }
    }

    #[test]
    fn the_file_size_gives_the_page_count_when_the_header_does_not() {
        // No size in the header.
        let mut pager1 = pager(image(&header(512, 0), 4)).unwrap();
        assert_eq!(pager1.page_count(), 4);
        assert!(pager1.read_page(4).is_ok());
        // A size that an older writer left behind.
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
    }

    #[test]
    fn a_short_or_foreign_file_is_not_a_database() {
        for bytes in [Vec::new(), vec![0u8; 99], vec![b'x'; 4096]] {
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
    }

    #[test]
    fn a_storage_error_is_returned() {
        let err = Pager::from_storage(Box::new(Failing)).err().unwrap();
        assert_eq!(err, Error::Io("no size".into()));
        assert!(Failing.read_at(0, &mut []).is_err());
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
    }

    #[test]
    fn more_pages_than_a_page_number_can_hold_is_corrupt() {
        let bytes = image(&header(512, 0), 1);
        let err = Pager::from_storage(Box::new(Huge(bytes))).err().unwrap();
        assert_eq!(err, Error::Corrupt("too many pages".into()));
    }
}
