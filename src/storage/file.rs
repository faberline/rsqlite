//! The file interface. The pager uses it, so a test can give bytes in memory
//! in place of a file.

use super::level::Level;
use super::lock::Locked;
#[cfg(unix)]
use super::real_path::folder_of;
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

    /// Remove the storage. Storage that is not a file gets the size 0.
    fn remove(&mut self) -> Result<()> {
        self.set_size(0)
    }

    /// Keep the open file at each look from now on, or open the file at the
    /// path again at the next look. While the connections of a WAL have it
    /// open, no program removes it, so a file at the path that is another one
    /// belongs to another database.
    fn keep_open(&mut self, _keep: bool) {}

    /// An error when the path has no file or another file than the open one.
    /// The files beside the path then belong to another database.
    fn check_in_place(&mut self) -> Result<()> {
        Ok(())
    }

    /// Make the earlier writes safe from a loss of power. This also makes
    /// the file itself safe: after the call, a loss of power cannot lose the
    /// name of a file that is new. So the order "write the journal, sync it,
    /// then write the database" is enough: the database never changes
    /// while the name of the journal can still be lost.
    fn sync(&mut self) -> Result<()>;

    /// Take a SHARED lock: a reader. No other user can write the storage
    /// until [`Storage::unlock`]. A lock that another user holds gives
    /// [`Error::Busy`]. Storage that only one pager can use has no lock.
    fn lock_shared(&mut self) -> Result<()> {
        Ok(())
    }

    /// Make the storage when it does not exist, with no content. A file that
    /// does not exist has no locks.
    fn make(&mut self) -> Result<()> {
        Ok(())
    }

    /// An error when the storage cannot be written. A commit in a shared WAL
    /// does not change or lock the database file, so it asks here.
    fn check_writable(&mut self) -> Result<()> {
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
    /// The path that the caller gave, for the messages about the database
    /// file. `None` when it is `path`.
    shown: Option<PathBuf>,
    file: Option<Handle>,
    /// A journal: the size 0 removes the file.
    remove_when_empty: bool,
    /// A database file: it has locks.
    database: bool,
    /// See [`Storage::keep_open`].
    kept: bool,
    /// The name of the file is not safe from a loss of power yet: the next
    /// sync also syncs the folder. A journal or a WAL file starts with the
    /// mark, because another program can have made the file and not synced
    /// it. A database file has the mark only after this storage made it. A
    /// removal of the file sets the mark again.
    name_unsafe: bool,
    /// What a test looks at: the calls, and a result for the sync of the
    /// folder.
    #[cfg(test)]
    trace: Option<Trace>,
}

/// The calls of a [`FileStorage`] in a test. A clone shares the list, so one
/// list can hold the calls of the database, the journal and the WAL file.
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(crate) struct Trace {
    pub(crate) calls: Rc<RefCell<Vec<String>>>,
    /// The name of the storage in the list.
    pub(crate) label: String,
    /// The result of the sync of the folder, in place of the system call.
    pub(crate) folder: Rc<std::cell::Cell<Option<ErrorKind>>>,
    /// The files that the storages opened: the label and the path.
    pub(crate) opened: Rc<RefCell<Vec<(String, PathBuf)>>>,
}

impl FileStorage {
    /// The database file at `path`.
    pub fn open(path: &Path) -> Result<FileStorage> {
        FileStorage::open_shown(path, None)
    }

    /// The database file at `path`. A message about it names `shown`, when
    /// there is one: the path that the caller gave.
    pub(super) fn open_shown(path: &Path, shown: Option<&Path>) -> Result<FileStorage> {
        let mut storage = FileStorage {
            path: path.to_path_buf(),
            shown: shown.map(Path::to_path_buf),
            file: None,
            remove_when_empty: false,
            database: true,
            kept: false,
            name_unsafe: false,
            #[cfg(test)]
            trace: None,
        };
        storage.handle(false)?;
        Ok(storage)
    }

    /// The journal file at `path`. The size 0 removes the file.
    pub fn journal(path: &Path) -> FileStorage {
        FileStorage {
            path: path.to_path_buf(),
            shown: None,
            file: None,
            remove_when_empty: true,
            database: false,
            kept: false,
            name_unsafe: true,
            #[cfg(test)]
            trace: None,
        }
    }

    /// The WAL file at `path`. It has no locks.
    pub(crate) fn side(path: &Path) -> FileStorage {
        FileStorage {
            path: path.to_path_buf(),
            shown: None,
            file: None,
            remove_when_empty: false,
            database: false,
            kept: false,
            name_unsafe: true,
            #[cfg(test)]
            trace: None,
        }
    }

    /// Record the calls of this storage as `<label> <call>` in `trace`.
    #[cfg(test)]
    pub(crate) fn traced(mut self, label: &str, trace: &Trace) -> FileStorage {
        self.trace = Some(Trace {
            label: label.to_string(),
            ..trace.clone()
        });
        self
    }

    /// Add a call to the list of the test.
    #[cfg(test)]
    fn note(&self, call: &str) {
        if let Some(trace) = &self.trace {
            let line = format!("{} {call}", trace.label);
            trace.calls.borrow_mut().push(line);
        }
    }

    #[cfg(not(test))]
    fn note(&self, _call: &str) {}

    /// The open file. `None` when the file does not exist and `create` is
    /// false. A file that cannot be written is opened for reading only. A
    /// file that this call makes gets the mark "the name is not safe yet".
    fn handle(&mut self, create: bool) -> Result<Option<&mut Handle>> {
        if self.file.is_none() {
            let open = |create: bool| {
                let mut options = OpenOptions::new();
                options.read(true).write(true).create(create);
                match options.open(&self.path) {
                    Err(e) if e.kind() == ErrorKind::PermissionDenied => File::open(&self.path),
                    other => other,
                }
            };
            let name = self.shown.as_ref().unwrap_or(&self.path).display();
            let opened = match open(false) {
                Err(e) if create && e.kind() == ErrorKind::NotFound => {
                    self.name_unsafe = true;
                    open(true)
                }
                other => other,
            };
            let file = match opened {
                Ok(file) => file,
                Err(e) if e.kind() == ErrorKind::NotFound && !create => return Ok(None),
                Err(e) => return Err(Error::Io(format!("cannot open {name}: {e}"))),
            };
            #[cfg(test)]
            if let Some(trace) = &self.trace {
                let opened = (trace.label.clone(), self.path.clone());
                trace.opened.borrow_mut().push(opened);
            }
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

    /// Sync the folder of the file, so a loss of power cannot lose its name.
    /// A folder that cannot be opened (no right to read it) and a file system
    /// without the sync of a folder give no error, as in the reference
    /// program. Another error does. There is no sync of a folder outside unix.
    #[cfg(unix)]
    fn sync_folder(&self) -> Result<()> {
        let folder = folder_of(&self.path);
        #[cfg(test)]
        self.note(&format!("sync folder {}", folder.display()));
        #[cfg(test)]
        if let Some(kind) = self.trace.as_ref().and_then(|trace| trace.folder.get()) {
            return folder_result(Err(kind.into()), &self.path);
        }
        folder_result(sync_one_folder(folder), &self.path)
    }

    #[cfg(not(unix))]
    fn sync_folder(&self) -> Result<()> {
        Ok(())
    }

    /// Go down to the lock level `to`.
    fn unlock_to(&mut self, to: Level) {
        if let Some(Handle::Database(locked)) = self.file.as_mut() {
            locked.unlock(to);
        }
    }
}

/// Remove the file at `path`. A file that does not exist is no error.
pub(super) fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// The `-shm` file of a database in WAL mode, on platforms that are not unix.
/// There, rsqlite does not use the index of the WAL in it: it makes the file
/// empty at each commit, so another program builds its index again.
#[cfg(not(unix))]
#[derive(Debug)]
pub(crate) struct Shm {
    path: PathBuf,
    held: Option<File>,
}

#[cfg(not(unix))]
impl Shm {
    pub(crate) fn new(path: &Path) -> Shm {
        Shm {
            path: path.to_path_buf(),
            held: None,
        }
    }

    /// True when the access has the file open.
    pub(crate) fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// Open the file. The file is made when it does not exist. A file that
    /// cannot be opened for writing gives an error.
    pub(crate) fn hold(&mut self) -> Result<()> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        let file = options.open(&self.path).map_err(|e| {
            let name = self.path.display();
            Error::Io(format!("cannot open {name}: {e}"))
        })?;
        self.held = Some(file);
        Ok(())
    }

    /// Close the file.
    pub(crate) fn free(&mut self) {
        self.held = None;
    }

    /// Make the file empty: the next SQLite connection builds its index of
    /// the WAL again.
    pub(crate) fn clear(&mut self) -> Result<()> {
        Ok(self.held.as_ref().map_or(Ok(()), |file| file.set_len(0))?)
    }
}

/// Sync one folder.
#[cfg(unix)]
fn sync_one_folder(folder: &Path) -> std::io::Result<()> {
    File::open(folder)?.sync_all()
}

/// The result of the sync of a folder. These errors are not errors of the
/// commit: the process has no right to open the folder, or the file system
/// has no sync of a folder.
#[cfg(unix)]
fn folder_result(result: std::io::Result<()>, path: &Path) -> Result<()> {
    match result {
        Err(e)
            if !matches!(
                e.kind(),
                ErrorKind::PermissionDenied | ErrorKind::InvalidInput | ErrorKind::Unsupported
            ) =>
        {
            let name = path.display();
            Err(Error::Io(format!("cannot sync the folder of {name}: {e}")))
        }
        _ => Ok(()),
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
        if !self.database && !self.kept {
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
        self.note("write");
        let file = self.made()?;
        Ok(write_all_at(file, offset, bytes)?)
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        if size == 0 && self.remove_when_empty {
            return self.remove();
        }
        self.note("set_size");
        Ok(self.made()?.set_len(size)?)
    }

    fn remove(&mut self) -> Result<()> {
        self.note("remove");
        self.file = None;
        // A new file with this name is not safe until the next sync.
        self.name_unsafe = true;
        remove_file(&self.path)
    }

    fn keep_open(&mut self, keep: bool) {
        self.kept = keep;
    }

    #[cfg(unix)]
    fn check_in_place(&mut self) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let there = match std::fs::metadata(&self.path) {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            other => Some(other?),
        };
        let key = |meta: std::fs::Metadata| (meta.dev(), meta.ino());
        let open = self.file.as_ref().map(|handle| handle.file().metadata());
        if there.map(key) != open.transpose()?.map(key) {
            let name = self.shown.as_ref().unwrap_or(&self.path).display();
            return Err(Error::Io(format!("{name} was moved or replaced")));
        }
        Ok(())
    }

    /// Sync the file. When the name of the file is not safe yet, sync its
    /// folder too, and then the mark goes. An error of the sync of the
    /// folder is an error of this call, and the mark stays.
    fn sync(&mut self) -> Result<()> {
        self.note("sync");
        let Some(handle) = &self.file else {
            return Ok(());
        };
        handle.file().sync_all()?;
        if self.name_unsafe {
            self.sync_folder()?;
            self.name_unsafe = false;
        }
        Ok(())
    }

    fn make(&mut self) -> Result<()> {
        self.made().map(|_| ())
    }

    #[cfg(unix)]
    fn check_writable(&mut self) -> Result<()> {
        self.locked()?
            .map_or(Ok(()), |locked| locked.check_writable())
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
