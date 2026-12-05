//! The header parser and the page reader, with files from the reference
//! program.

use crate::format::TextEncoding;
use crate::reference::{self, TempDir};
use crate::storage::Pager;
use crate::Error;

#[test]
fn a_database_from_sqlite_opens() {
    let dir = TempDir::new("pager-open");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA page_size = 1024;
         PRAGMA user_version = 77;
         PRAGMA application_id = 1234;
         CREATE TABLE t(a);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
         INSERT INTO t SELECT printf('%0100d', i) FROM n;",
    )
    .unwrap();
    let bytes = std::fs::read(&db).unwrap();
    let mut pager = Pager::open(&db).unwrap();
    let header = pager.header().clone();
    assert_eq!(header.page_size, 1024);
    assert_eq!(header.user_version, 77);
    assert_eq!(header.application_id, 1234);
    assert_eq!(header.text_encoding, TextEncoding::Utf8);
    assert_eq!(header.schema_format, 4);
    assert_eq!(header.sqlite_version, 3_054_001);
    assert_eq!((header.write_version, header.read_version), (1, 1));
    assert!(pager.page_count() > 10);
    assert_eq!(pager.page_count() as usize, bytes.len() / 1024);
    assert_eq!(pager.read_page(1).unwrap(), bytes[..1024]);
    let last = pager.page_count();
    assert_eq!(pager.read_page(last).unwrap(), bytes[bytes.len() - 1024..]);
    assert!(pager.read_page(last + 1).is_err());
}

#[test]
fn each_page_size_and_encoding_from_sqlite_opens() {
    let dir = TempDir::new("pager-sizes");
    let encodings = [
        ("UTF-8", TextEncoding::Utf8),
        ("UTF-16le", TextEncoding::Utf16Le),
        ("UTF-16be", TextEncoding::Utf16Be),
    ];
    for (i, shift) in (9..=16).enumerate() {
        let (name, encoding) = encodings[i % 3];
        let db = dir.file(&format!("{shift}.db"));
        reference::exec(
            &db,
            &format!(
                "PRAGMA page_size = {}; PRAGMA encoding = '{name}'; CREATE TABLE t(a);",
                1u32 << shift
            ),
        )
        .unwrap();
        let pager = Pager::open(&db).unwrap();
        assert_eq!(pager.header().page_size, 1 << shift);
        assert_eq!(pager.header().text_encoding, encoding);
        assert_eq!(pager.page_count(), 2);
    }
}

#[test]
fn a_database_with_no_schema_opens() {
    let dir = TempDir::new("pager-noschema");
    let db = dir.file("a.db");
    reference::exec(&db, "PRAGMA user_version = 5;").unwrap();
    let pager = Pager::open(&db).unwrap();
    assert_eq!(pager.header().user_version, 5);
    assert_eq!(pager.page_count(), 1);
}

#[test]
fn a_wal_database_opens_when_the_wal_file_is_absent_or_empty() {
    let dir = TempDir::new("pager-wal");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA journal_mode = WAL; CREATE TABLE t(a); INSERT INTO t VALUES (1);",
    )
    .unwrap();
    let wal = dir.file("a.db-wal");
    assert!(!wal.exists(), "sqlite3 removes the WAL file at exit");
    let pager = Pager::open(&db).unwrap();
    assert_eq!(
        (pager.header().write_version, pager.header().read_version),
        (2, 2)
    );
    std::fs::write(&wal, b"").unwrap();
    assert!(Pager::open(&db).is_ok());
    // Bytes that are not a WAL header have no frames, so the WAL is ignored.
    std::fs::write(&wal, b"frames").unwrap();
    assert!(Pager::open(&db).is_ok());
}

#[test]
fn a_missing_file_is_empty_and_a_foreign_file_is_an_error() {
    let dir = TempDir::new("pager-errors");
    // A file that does not exist is an empty database. Nothing makes the
    // file before the first commit.
    let absent = dir.file("absent.db");
    assert_eq!(Pager::open(&absent).unwrap().page_count(), 1);
    assert!(!absent.exists());
    let text = dir.file("notes.txt");
    std::fs::write(&text, "x".repeat(200)).unwrap();
    let err = Pager::open(&text).err().unwrap();
    assert!(matches!(err, Error::NotADatabase(_)), "{err}");
    std::fs::write(&text, "short").unwrap();
    let err = Pager::open(&text).err().unwrap();
    assert!(matches!(err, Error::NotADatabase(_)), "{err}");
}
