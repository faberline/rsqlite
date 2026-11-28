//! The one integration test binary of this repository.
//! See https://github.com/faberline/aw/blob/main/docs/standards/rust-tests.md

mod harness;
mod reference;

#[test]
fn header_with_magic_is_recognized() {
    let mut page = vec![0u8; 100];
    page[..16].copy_from_slice(rsqlite::SQLITE3_MAGIC);
    assert!(rsqlite::has_sqlite3_magic(&page));
}
