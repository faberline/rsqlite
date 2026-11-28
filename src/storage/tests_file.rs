use super::file::{FileStorage, MemStorage, Storage};
use crate::error::Error;
use std::path::PathBuf;

#[test]
fn memory_storage_reads_a_range() {
    let mut storage = MemStorage::new(vec![1, 2, 3, 4, 5]);
    assert_eq!(storage.size().unwrap(), 5);
    let mut buf = [0u8; 2];
    storage.read_at(3, &mut buf).unwrap();
    assert_eq!(buf, [4, 5]);
}

#[test]
fn memory_storage_rejects_a_read_past_the_end() {
    let mut storage = MemStorage::new(vec![1, 2, 3]);
    let mut buf = [0u8; 2];
    assert!(matches!(storage.read_at(2, &mut buf), Err(Error::Io(_))));
    assert!(matches!(
        storage.read_at(u64::MAX, &mut buf),
        Err(Error::Io(_))
    ));
}

#[test]
fn memory_storage_writes_and_a_clone_sees_the_bytes() {
    let mut storage = MemStorage::default();
    let view = storage.clone();
    storage.write_at(2, &[7, 8]).unwrap();
    assert_eq!(view.bytes(), [0, 0, 7, 8]);
    storage.write_at(0, &[1]).unwrap();
    storage.set_size(3).unwrap();
    storage.sync().unwrap();
    storage.lock().unwrap();
    storage.unlock();
    assert_eq!(view.bytes(), [1, 0, 7]);
    storage.set_size(5).unwrap();
    assert_eq!(view.bytes(), [1, 0, 7, 0, 0]);
}

fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rsqlite-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_file_is_made_by_the_first_write() {
    let dir = folder("made");
    let path = dir.join("a.db");
    let mut storage = FileStorage::open(&path).unwrap();
    assert_eq!(storage.size().unwrap(), 0);
    assert!(storage.read_at(0, &mut [0u8; 1]).is_err());
    storage.sync().unwrap();
    assert!(!path.exists());
    storage.write_at(1, &[5, 6]).unwrap();
    storage.sync().unwrap();
    assert_eq!(storage.size().unwrap(), 3);
    let mut buf = [9u8; 3];
    storage.read_at(0, &mut buf).unwrap();
    assert_eq!(buf, [0, 5, 6]);
    storage.set_size(0).unwrap();
    assert!(path.exists());

    // Only one user of the file has the write lock.
    let mut other = FileStorage::open(&path).unwrap();
    storage.lock().unwrap();
    let err = other.lock().unwrap_err();
    assert_eq!(err.to_string(), "database is locked");
    storage.unlock();
    other.lock().unwrap();
    drop(other);
    storage.lock().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_journal_file_goes_away_when_it_is_empty() {
    let dir = folder("journal");
    let path = dir.join("a.db-journal");
    let mut journal = FileStorage::journal(&path);
    journal.set_size(0).unwrap();
    // A file that does not exist has no lock.
    journal.lock().unwrap();
    journal.unlock();
    journal.set_size(4).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), [0; 4]);
    journal.set_size(0).unwrap();
    assert!(!path.exists());
    assert_eq!(journal.size().unwrap(), 0);

    // The folder of the file is not there: the file cannot be made.
    let mut lost = FileStorage::journal(&dir.join("no/a.db-journal"));
    assert!(lost.write_at(0, &[1]).is_err());
    assert!(lost.set_size(1).is_err());
    // The path is a folder: it cannot be removed as a file.
    assert!(FileStorage::journal(&dir).set_size(0).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_file_without_the_write_permission_is_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = folder("readonly");
    let path = dir.join("a.db");
    std::fs::write(&path, b"abc").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    let mut storage = FileStorage::open(&path).unwrap();
    let mut buf = [0u8; 3];
    storage.read_at(0, &mut buf).unwrap();
    assert_eq!(&buf, b"abc");
    assert!(storage.write_at(0, b"x").is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
