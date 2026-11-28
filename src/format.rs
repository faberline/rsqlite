//! The SQLite 3 database file format.

/// The first 16 bytes of every SQLite 3 database file.
pub const SQLITE3_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// Returns `true` when `bytes` starts with the SQLite 3 magic string.
pub fn has_sqlite3_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(SQLITE3_MAGIC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_is_16_bytes_and_ends_with_nul() {
        assert_eq!(SQLITE3_MAGIC.len(), 16);
        assert_eq!(SQLITE3_MAGIC[15], 0);
    }

    #[test]
    fn short_or_other_input_has_no_magic() {
        assert!(!has_sqlite3_magic(b""));
        assert!(!has_sqlite3_magic(b"SQLite format 3"));
        assert!(!has_sqlite3_magic(b"SQLite format 2\0"));
    }
}
