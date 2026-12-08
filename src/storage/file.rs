//! The file interface. The pager uses it, so a test can give bytes in memory
//! in place of a file.

use super::level::Level;
use super::lock::Locked;
use crate::error::{Error, Result};
use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
#[cfg(not(unix))]
use std::io::{Read, Seek, SeekFrom, Write};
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

    /// Take a SHARED lock: a reader. No other user can write the storage
    /// until [`Storage::unlock`]. A lock that another user holds gives
    /// [`Error::Busy`]. Storage that only one pager can use has no lock.
    fn lock_shared(&mut self) -> Result<()> {
        Ok(())
    }

    /// Take the write lock (RESERVED, and SHARED first when needed). Other
    /// users can still read, but no other user can take the write lock. A
    /// lock that another user holds gives [`Error::Busy`].
    fn lock(&mut self) -> Result<()> {
        Ok(())
    }

    /// Take the EXCLUSIVE lock before the storage changes: no other user
    /// reads. When another user holds a lock, the result is [`Error::Busy`]
    /// and the lock stays as it was.
    fn lock_exclusive(&mut self) -> Result<()> {
        Ok(())
    }

    /// Keep only the SHARED lock.
    fn unlock_to_shared(&mut self) {}

    /// Release all locks.
    fn unlock(&mut self) {}

    /// True when another user holds the write lock: a journal beside the
    /// storage then belongs to a transaction that runs now.
    fn reserved_by_other(&mut self) -> Result<bool> {
        Ok(false)
    }
}

/// An open file: a database file with its locks, or a journal or a WAL file
/// without locks.
#[derive(Debug)]
enum Handle {
    Database(Locked),
    Side(File),
}

impl Handle {
    fn file(&self) -> &File {
        match self {
            Handle::Database(locked) => locked.file(),
            Handle::Side(file) => file,
        }
    }
}

/// A file on disk.
///
/// The file is opened at the first use. A file that does not exist has the
/// size 0, and the first write makes it. A database file has the locks of
/// SQLite: on unix the byte-range locks of the reference version, which
/// work together with other programs; on other platforms a lock of the whole
/// file for a writer.
#[derive(Debug)]
pub struct FileStorage {
    path: PathBuf,
    file: Option<Handle>,
    /// A journal: the size 0 removes the file.
    remove_when_empty: bool,
    /// A database file: it has locks.
    database: bool,
}

impl FileStorage {
    /// The database file at `path`.
    pub fn open(path: &Path) -> Result<FileStorage> {
        let mut storage = FileStorage {
            path: path.to_path_buf(),
            file: None,
            remove_when_empty: false,
            database: true,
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
            database: false,
        }
    }

    /// The WAL file at `path`. It has no locks.
    pub(crate) fn side(path: &Path) -> FileStorage {
        FileStorage {
            path: path.to_path_buf(),
            file: None,
            remove_when_empty: false,
            database: false,
        }
    }

    /// The open file. `None` when the file does not exist and `create` is
    /// false. A file that cannot be written is opened for reading only.
    fn handle(&mut self, create: bool) -> Result<Option<&mut Handle>> {
        if self.file.is_none() {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(create);
            let opened = match options.open(&self.path) {
                Err(e) if e.kind() == ErrorKind::PermissionDenied => File::open(&self.path),
                other => other,
            };
            let name = self.path.display();
            let file = match opened {
                Ok(file) => file,
                Err(e) if e.kind() == ErrorKind::NotFound && !create => return Ok(None),
                Err(e) => return Err(Error::Io(format!("cannot open {name}: {e}"))),
            };
            self.file = Some(if self.database {
                Handle::Database(Locked::join(file)?)
            } else {
                Handle::Side(file)
            });
        }
        Ok(self.file.as_mut())
    }

    /// The open file. The file is made when it does not exist.
    fn made(&mut self) -> Result<&File> {
        let handle = self.handle(true)?;
        Ok(handle.expect("the file was made").file())
    }

    /// The locks of the database file. `None` for a file without locks, and
    /// for a database file that does not exist yet: the first write makes it.
    fn locked(&mut self) -> Result<Option<&mut Locked>> {
        if !self.database {
            return Ok(None);
        }
        Ok(match self.handle(false)? {
            Some(Handle::Database(locked)) => Some(locked),
            _ => None,
        })
    }

    /// Go down to the lock level `to`.
    fn unlock_to(&mut self, to: Level) {
        if let Some(Handle::Database(locked)) = self.file.as_mut() {
            locked.unlock(to);
        }
    }
}

/// The `-shm` file of a database in WAL mode. rsqlite does not keep the
/// index of the WAL in it. So it holds the write lock on the DMS byte while
/// it uses the WAL: then no SQLite connection of another process has the
/// WAL open. The lock goes at the end of each access, and the next access
/// opens the file again, because SQLite can remove it and make a new one.
#[derive(Debug)]
pub(crate) struct Shm {
    path: PathBuf,
    held: Option<Locked>,
}

impl Shm {
    pub(crate) fn new(path: &Path) -> Shm {
        Shm {
            path: path.to_path_buf(),
            held: None,
        }
    }

    /// True when the access holds the lock.
    pub(crate) fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// Take the lock. It gives [`Error::Busy`] when another program has the
    /// WAL open. The file is made when it does not exist. A file that cannot
    /// be opened for writing gives an error: without the lock, the WAL is
    /// not safe from other programs.
    pub(crate) fn hold(&mut self) -> Result<()> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        let file = options.open(&self.path).map_err(|e| {
            let name = self.path.display();
            Error::Io(format!("cannot open {name}: {e}"))
        })?;
        let mut locked = Locked::join(file)?;
        locked.hold_dms()?;
        self.held = Some(locked);
        Ok(())
    }

    /// Release the lock.
    pub(crate) fn free(&mut self) {
        self.held = None;
    }

    /// Make the file empty while the lock is held: the next SQLite
    /// connection builds its index of the WAL again.
    pub(crate) fn clear(&mut self) -> Result<()> {
        let held = self.held.as_ref();
        Ok(held.map_or(Ok(()), |locked| locked.file().set_len(0))?)
    }
}

/// Read `buf.len()` bytes at `offset`.
#[cfg(unix)]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

/// Write all of `bytes` at `offset`.
#[cfg(unix)]
fn write_all_at(file: &File, offset: u64, bytes: &[u8]) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, offset)
}

#[cfg(not(unix))]
fn read_exact_at(mut file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buf)
}

#[cfg(not(unix))]
fn write_all_at(mut file: &File, offset: u64, bytes: &[u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)
}

impl Storage for FileStorage {
    fn size(&mut self) -> Result<u64> {
        if !self.database {
            // Another program can remove a journal or a WAL file and make a
            // new one: such a file is opened again at each look.
            self.file = None;
        }
        match self.handle(false)? {
            Some(handle) => Ok(handle.file().metadata()?.len()),
            None => Ok(0),
        }
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let missing = || Error::Io("the file does not exist".to_string());
        let handle = self.handle(false)?.ok_or_else(missing)?;
        Ok(read_exact_at(handle.file(), offset, buf)?)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let file = self.made()?;
        Ok(write_all_at(file, offset, bytes)?)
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
            Some(handle) => Ok(handle.file().sync_all()?),
            None => Ok(()),
        }
    }

    fn lock_shared(&mut self) -> Result<()> {
        match self.locked()? {
            Some(locked) => locked.lock(Level::Shared),
            None => Ok(()),
        }
    }

    fn lock(&mut self) -> Result<()> {
        match self.locked()? {
            Some(locked) => locked.lock(Level::Reserved),
            None => Ok(()),
        }
    }

    fn lock_exclusive(&mut self) -> Result<()> {
        match self.locked()? {
            Some(locked) => locked.lock(Level::Exclusive),
            None => Ok(()),
        }
    }

    fn unlock_to_shared(&mut self) {
        self.unlock_to(Level::Shared);
    }

    fn unlock(&mut self) {
        self.unlock_to(Level::None);
    }

    fn reserved_by_other(&mut self) -> Result<bool> {
        self.locked()?
            .map_or(Ok(false), |locked| locked.reserved_by_other())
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
