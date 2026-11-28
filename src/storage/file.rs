//! The file interface. The pager uses it, so a test can give bytes in memory
//! in place of a file.

use crate::error::{Error, Result};
use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// A sequence of bytes that holds a database or a journal.
pub trait Storage {
    /// The number of bytes.
    fn size(&mut self) -> Result<u64>;

    /// Fill `buf` with the bytes that start at `offset`. It is an error when
    /// the storage has fewer bytes.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()>;

    /// Write `bytes` at `offset`. The storage grows when the write goes past
    /// the end.
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()>;

    /// Set the number of bytes. New bytes are zero.
    fn set_size(&mut self, size: u64) -> Result<()>;

    /// Make the earlier writes safe from a loss of power.
    fn sync(&mut self) -> Result<()>;

    /// Take the write lock. It is an error when another user of the storage
    /// has the lock. Storage that only one pager can use has no lock.
    fn lock(&mut self) -> Result<()> {
        Ok(())
    }

    /// Release the write lock.
    fn unlock(&mut self) {}
}

/// A file on disk.
///
/// The file is opened at the first use. A file that does not exist has the
/// size 0, and the first write makes it. The write lock is a lock of the
/// operating system on the whole file (`flock`).
#[derive(Debug)]
pub struct FileStorage {
    path: PathBuf,
    file: Option<File>,
    remove_when_empty: bool,
}

impl FileStorage {
    /// The database file at `path`.
    pub fn open(path: &Path) -> Result<FileStorage> {
        let mut storage = FileStorage {
            path: path.to_path_buf(),
            file: None,
            remove_when_empty: false,
        };
        storage.handle(false)?;
        Ok(storage)
    }

    /// The journal file at `path`. The size 0 removes the file.
    pub fn journal(path: &Path) -> FileStorage {
        FileStorage {
            path: path.to_path_buf(),
            file: None,
            remove_when_empty: true,
        }
    }

    /// The open file. `None` when the file does not exist and `create` is
    /// false. A file that cannot be written is opened for reading only.
    fn handle(&mut self, create: bool) -> Result<Option<&mut File>> {
        if self.file.is_none() {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(create);
            let opened = match options.open(&self.path) {
                Err(e) if e.kind() == ErrorKind::PermissionDenied => File::open(&self.path),
                other => other,
            };
            let name = self.path.display();
            match opened {
                Ok(file) => self.file = Some(file),
                Err(e) if e.kind() == ErrorKind::NotFound && !create => return Ok(None),
                Err(e) => return Err(Error::Io(format!("cannot open {name}: {e}"))),
            }
        }
        Ok(self.file.as_mut())
    }

    /// The open file. The file is made when it does not exist.
    fn made(&mut self) -> Result<&mut File> {
        let file = self.handle(true)?;
        Ok(file.expect("the file was made"))
    }
}

impl Storage for FileStorage {
    fn size(&mut self) -> Result<u64> {
        match self.handle(false)? {
            Some(file) => Ok(file.metadata()?.len()),
            None => Ok(0),
        }
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let missing = || Error::Io("the file does not exist".to_string());
        let file = self.handle(false)?.ok_or_else(missing)?;
        file.seek(SeekFrom::Start(offset))?;
        Ok(file.read_exact(buf)?)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let file = self.made()?;
        file.seek(SeekFrom::Start(offset))?;
        Ok(file.write_all(bytes)?)
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        if size == 0 && self.remove_when_empty {
            self.file = None;
            return match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        }
        Ok(self.made()?.set_len(size)?)
    }

    fn sync(&mut self) -> Result<()> {
        match &self.file {
            Some(file) => Ok(file.sync_all()?),
            None => Ok(()),
        }
    }

    fn lock(&mut self) -> Result<()> {
        let locked = |_| Error::Sql("database is locked".to_string());
        match self.handle(false)? {
            Some(file) => file.try_lock().map_err(locked),
            None => Ok(()),
        }
    }

    fn unlock(&mut self) {
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

/// Bytes in memory. A clone shares the bytes, so a test can keep a clone and
/// look at the bytes that a pager wrote.
#[derive(Clone, Debug, Default)]
pub struct MemStorage {
    bytes: Rc<RefCell<Vec<u8>>>,
}

impl MemStorage {
    /// A storage that holds `bytes`.
    pub fn new(bytes: Vec<u8>) -> MemStorage {
        MemStorage {
            bytes: Rc::new(RefCell::new(bytes)),
        }
    }

    /// A copy of the bytes.
    pub fn bytes(&self) -> Vec<u8> {
        self.bytes.borrow().clone()
    }
}

impl Storage for MemStorage {
    fn size(&mut self) -> Result<u64> {
        Ok(self.bytes.borrow().len() as u64)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let bytes = self.bytes.borrow();
        let part = usize::try_from(offset)
            .ok()
            .and_then(|start| Some(start..start.checked_add(buf.len())?))
            .and_then(|range| bytes.get(range));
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

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let mut all = self.bytes.borrow_mut();
        let start = offset as usize;
        let end = start + bytes.len();
        if all.len() < end {
            all.resize(end, 0);
        }
        all[start..end].copy_from_slice(bytes);
        Ok(())
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        self.bytes.borrow_mut().resize(size as usize, 0);
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
}
