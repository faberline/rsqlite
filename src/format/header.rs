//! The 100-byte database header at the start of the file.

use crate::error::{Error, Result};

/// The first 16 bytes of every SQLite 3 database file.
pub const SQLITE3_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// The size of the database header in bytes.
pub const HEADER_SIZE: usize = 100;

/// The version number of the reference version, SQLite 3.54.1, as the header
/// stores it.
pub const REFERENCE_VERSION_NUMBER: u32 = 3_054_001;

/// Returns `true` when `bytes` starts with the SQLite 3 magic string.
pub fn has_sqlite3_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(SQLITE3_MAGIC)
}

/// The encoding of the TEXT values in a database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// The parsed database header. All fields are in the file as big-endian
/// numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// The page size in bytes: a power of two from 512 to 65536.
    pub page_size: u32,
    /// File format write version: 1 is rollback journal, 2 is WAL.
    pub write_version: u8,
    /// File format read version: 1 is rollback journal, 2 is WAL.
    pub read_version: u8,
    /// Unused bytes at the end of each page.
    pub reserved_space: u8,
    /// Maximum embedded payload fraction. Always 64.
    pub max_payload_fraction: u8,
    /// Minimum embedded payload fraction. Always 32.
    pub min_payload_fraction: u8,
    /// Leaf payload fraction. Always 32.
    pub leaf_payload_fraction: u8,
    /// File change counter.
    pub change_counter: u32,
    /// The size of the database in pages, as the header records it.
    pub database_size: u32,
    /// The page number of the first freelist trunk page, or 0.
    pub first_freelist_trunk: u32,
    /// The number of freelist pages.
    pub freelist_pages: u32,
    /// The schema cookie. It changes when the schema changes.
    pub schema_cookie: u32,
    /// The schema format number: 0 (no schema yet) to 4.
    pub schema_format: u32,
    /// The default page cache size.
    pub default_cache_size: i32,
    /// The largest root page number, when auto-vacuum is on. In other cases 0.
    pub largest_root_page: u32,
    /// The text encoding.
    pub text_encoding: TextEncoding,
    /// The user version, from `PRAGMA user_version`.
    pub user_version: i32,
    /// Not zero for incremental-vacuum mode.
    pub incremental_vacuum: u32,
    /// The application id, from `PRAGMA application_id`.
    pub application_id: u32,
    /// The change counter value when `sqlite_version` was written.
    pub version_valid_for: u32,
    /// The version number of the library that last wrote the file.
    pub sqlite_version: u32,
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl Header {
    /// The header of a database with `database_size` pages that rsqlite
    /// makes: UTF-8 text, schema format 4 and a rollback journal.
    pub fn new(page_size: u32, database_size: u32) -> Header {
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
            sqlite_version: REFERENCE_VERSION_NUMBER,
        }
    }

    /// Parse the header from the first bytes of a database file.
    pub fn parse(bytes: &[u8]) -> Result<Header> {
        if bytes.len() < HEADER_SIZE {
            return Err(Error::NotADatabase(format!(
                "the file has {} bytes, and the header needs {HEADER_SIZE}",
                bytes.len()
            )));
        }
        if !has_sqlite3_magic(bytes) {
            return Err(Error::NotADatabase(
                "the file does not start with the SQLite 3 magic string".into(),
            ));
        }
        let raw_size = u32::from(u16::from_be_bytes([bytes[16], bytes[17]]));
        let page_size = if raw_size == 1 { 65536 } else { raw_size };
        if !(512..=65536).contains(&page_size) || !page_size.is_power_of_two() {
            return Err(Error::Corrupt(format!("invalid page size {raw_size}")));
        }
        let reserved_space = bytes[20];
        if page_size - u32::from(reserved_space) < 480 {
            return Err(Error::Corrupt(format!(
                "reserved space {reserved_space} leaves less than 480 usable bytes in a page"
            )));
        }
        if bytes[21..24] != [64, 32, 32] {
            return Err(Error::Corrupt("invalid payload fractions".into()));
        }
        let (write_version, read_version) = (bytes[18], bytes[19]);
        if read_version > 2 {
            return Err(Error::Unsupported(format!(
                "file format read version {read_version}"
            )));
        }
        let schema_format = be32(bytes, 44);
        if schema_format > 4 {
            return Err(Error::Unsupported(format!("schema format {schema_format}")));
        }
        // The reference program uses only the low two bits of the field, so
        // each value has a meaning. 0 is in a file that has no schema yet.
        let text_encoding = match be32(bytes, 56) & 3 {
            0 | 1 => TextEncoding::Utf8,
            2 => TextEncoding::Utf16Le,
            _ => TextEncoding::Utf16Be,
        };
        Ok(Header {
            page_size,
            write_version,
            read_version,
            reserved_space,
            max_payload_fraction: bytes[21],
            min_payload_fraction: bytes[22],
            leaf_payload_fraction: bytes[23],
            change_counter: be32(bytes, 24),
            database_size: be32(bytes, 28),
            first_freelist_trunk: be32(bytes, 32),
            freelist_pages: be32(bytes, 36),
            schema_cookie: be32(bytes, 40),
            schema_format,
            default_cache_size: be32(bytes, 48) as i32,
            largest_root_page: be32(bytes, 52),
            text_encoding,
            user_version: be32(bytes, 60) as i32,
            incremental_vacuum: be32(bytes, 64),
            application_id: be32(bytes, 68),
            version_valid_for: be32(bytes, 92),
            sqlite_version: be32(bytes, 96),
        })
    }

    /// The 100 bytes of the header.
    pub fn to_bytes(&self) -> [u8; HEADER_SIZE] {
        let mut out = [0u8; HEADER_SIZE];
        out[..16].copy_from_slice(SQLITE3_MAGIC);
        let raw_size = if self.page_size == 65536 {
            1
        } else {
            self.page_size as u16
        };
        out[16..18].copy_from_slice(&raw_size.to_be_bytes());
        out[18] = self.write_version;
        out[19] = self.read_version;
        out[20] = self.reserved_space;
        out[21] = self.max_payload_fraction;
        out[22] = self.min_payload_fraction;
        out[23] = self.leaf_payload_fraction;
        let encoding = match self.text_encoding {
            TextEncoding::Utf8 => 1,
            TextEncoding::Utf16Le => 2,
            TextEncoding::Utf16Be => 3,
        };
        let words = [
            (24, self.change_counter),
            (28, self.database_size),
            (32, self.first_freelist_trunk),
            (36, self.freelist_pages),
            (40, self.schema_cookie),
            (44, self.schema_format),
            (48, self.default_cache_size as u32),
            (52, self.largest_root_page),
            (56, encoding),
            (60, self.user_version as u32),
            (64, self.incremental_vacuum),
            (68, self.application_id),
            (92, self.version_valid_for),
            (96, self.sqlite_version),
        ];
        for (at, word) in words {
            out[at..at + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    /// The bytes of a page that hold content: the page size minus the
    /// reserved space.
    pub fn usable_size(&self) -> u32 {
        self.page_size - u32::from(self.reserved_space)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Header {
        Header {
            page_size: 4096,
            write_version: 1,
            read_version: 1,
            reserved_space: 0,
            max_payload_fraction: 64,
            min_payload_fraction: 32,
            leaf_payload_fraction: 32,
            change_counter: 7,
            database_size: 3,
            first_freelist_trunk: 2,
            freelist_pages: 1,
            schema_cookie: 5,
            schema_format: 4,
            default_cache_size: -2000,
            largest_root_page: 0,
            text_encoding: TextEncoding::Utf8,
            user_version: -3,
            incremental_vacuum: 0,
            application_id: 0xdead_beef,
            version_valid_for: 7,
            sqlite_version: 3_054_001,
        }
    }

    #[test]
    fn a_new_header_is_valid() {
        let header = Header::new(4096, 1);
        assert_eq!(Header::parse(&header.to_bytes()).unwrap(), header);
        assert_eq!(header.sqlite_version, 3_054_001);
    }

    #[test]
    fn magic_is_recognized() {
        assert!(has_sqlite3_magic(b"SQLite format 3\0rest of the header"));
    }

    #[test]
    fn other_bytes_are_rejected() {
        assert!(!has_sqlite3_magic(b""));
        assert!(!has_sqlite3_magic(b"SQLite format 3"));
        assert!(!has_sqlite3_magic(b"SQLite format 2\0"));
    }

    #[test]
    fn every_field_survives_a_round_trip() {
        let header = sample();
        assert_eq!(Header::parse(&header.to_bytes()).unwrap(), header);
    }

    #[test]
    fn each_page_size_parses() {
        for shift in 9..=16 {
            let mut header = sample();
            header.page_size = 1 << shift;
            let bytes = header.to_bytes();
            if shift == 16 {
                assert_eq!(bytes[16..18], [0, 1]);
            }
            let parsed = Header::parse(&bytes).unwrap();
            assert_eq!(parsed.page_size, 1 << shift);
            assert_eq!(parsed.usable_size(), 1 << shift);
        }
    }

    #[test]
    fn each_text_encoding_parses() {
        for encoding in [
            TextEncoding::Utf8,
            TextEncoding::Utf16Le,
            TextEncoding::Utf16Be,
        ] {
            let mut header = sample();
            header.text_encoding = encoding;
            assert_eq!(
                Header::parse(&header.to_bytes()).unwrap().text_encoding,
                encoding
            );
        }
        let mut bytes = sample().to_bytes();
        bytes[59] = 0;
        assert_eq!(
            Header::parse(&bytes).unwrap().text_encoding,
            TextEncoding::Utf8
        );
    }

    #[test]
    fn reserved_space_lowers_the_usable_size() {
        let mut header = sample();
        header.reserved_space = 32;
        assert_eq!(
            Header::parse(&header.to_bytes()).unwrap().usable_size(),
            4064
        );
    }

    fn error_with(change: impl Fn(&mut [u8; HEADER_SIZE])) -> Error {
        let mut bytes = sample().to_bytes();
        change(&mut bytes);
        Header::parse(&bytes).unwrap_err()
    }

    #[test]
    fn a_short_file_is_not_a_database() {
        let bytes = sample().to_bytes();
        let err = Header::parse(&bytes[..99]).unwrap_err();
        assert!(matches!(err, Error::NotADatabase(_)), "{err}");
        assert!(matches!(
            Header::parse(&[]).unwrap_err(),
            Error::NotADatabase(_)
        ));
    }

    #[test]
    fn a_wrong_magic_string_is_not_a_database() {
        let err = error_with(|b| b[0] = b'X');
        assert!(matches!(err, Error::NotADatabase(_)), "{err}");
    }

    #[test]
    fn an_invalid_page_size_is_corrupt() {
        for raw in [0u16, 2, 256, 511, 1000, 4097, 32769] {
            let err = error_with(|b| b[16..18].copy_from_slice(&raw.to_be_bytes()));
            assert_eq!(err, Error::Corrupt(format!("invalid page size {raw}")));
        }
    }

    #[test]
    fn too_much_reserved_space_is_corrupt() {
        let err = error_with(|b| {
            b[16..18].copy_from_slice(&512u16.to_be_bytes());
            b[20] = 33;
        });
        assert!(matches!(err, Error::Corrupt(_)), "{err}");
    }

    #[test]
    fn wrong_payload_fractions_are_corrupt() {
        for at in 21..24 {
            let err = error_with(|b| b[at] = 1);
            assert_eq!(err, Error::Corrupt("invalid payload fractions".into()));
        }
    }

    #[test]
    fn a_newer_read_version_is_unsupported() {
        let err = error_with(|b| b[19] = 3);
        assert!(matches!(err, Error::Unsupported(_)), "{err}");
    }

    #[test]
    fn a_newer_schema_format_is_unsupported() {
        let err = error_with(|b| b[47] = 5);
        assert!(matches!(err, Error::Unsupported(_)), "{err}");
    }

    #[test]
    fn a_text_encoding_uses_its_low_two_bits() {
        // Fault of the fuzz test `corrupt`: the reference program reads a
        // file with the value 4 or 0x80000001 as UTF-8, and rsqlite
        // refused it.
        for (value, want) in [
            (4u32, TextEncoding::Utf8),
            (5, TextEncoding::Utf8),
            (8, TextEncoding::Utf8),
            (0x8000_0002, TextEncoding::Utf16Le),
            (7, TextEncoding::Utf16Be),
        ] {
            let mut bytes = sample().to_bytes();
            bytes[56..60].copy_from_slice(&value.to_be_bytes());
            assert_eq!(
                Header::parse(&bytes).unwrap().text_encoding,
                want,
                "{value}"
            );
        }
    }
}
