//! The file interface. The page reader uses it, so a test can give bytes in
//! memory in place of a file.

use crate::error::{Error, Result};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// A sequence of bytes that holds a database.
pub trait Storage {
    /// The number of bytes.
    fn size(&mut self) -> Result<u64>;

    /// Fill `buf` with the bytes that start at `offset`. It is an error when
    /// the storage has fewer bytes.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()>;
}

/// A database file on disk, open for reading.
#[derive(Debug)]
pub struct FileStorage {
    file: std::fs::File,
}

impl FileStorage {
    /// Open the file at `path` for reading.
    pub fn open(path: &Path) -> Result<FileStorage> {
        let file = std::fs::File::open(path)
            .map_err(|e| Error::Io(format!("cannot open {}: {e}", path.display())))?;
        Ok(FileStorage { file })
    }
}

impl Storage for FileStorage {
    fn size(&mut self) -> Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.file.seek(SeekFrom::Start(offset))?;
        Ok(self.file.read_exact(buf)?)
    }
}

/// A database in memory.
#[derive(Clone, Debug, Default)]
pub struct MemStorage {
    bytes: Vec<u8>,
}

impl MemStorage {
    /// A storage with the content `bytes`.
    pub fn new(bytes: Vec<u8>) -> MemStorage {
        MemStorage { bytes }
    }
}

impl Storage for MemStorage {
    fn size(&mut self) -> Result<u64> {
        Ok(self.bytes.len() as u64)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let part = usize::try_from(offset)
            .ok()
            .and_then(|start| Some(start..start.checked_add(buf.len())?))
            .and_then(|range| self.bytes.get(range));
        match part {
            Some(part) => {
                buf.copy_from_slice(part);
                Ok(())
            }
            None => Err(Error::Io(format!(
                "read of {} bytes at offset {offset} is past the end",
                buf.len()
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
