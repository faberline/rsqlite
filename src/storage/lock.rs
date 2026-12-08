//! The file locks of SQLite on unix: POSIX advisory locks on some bytes of
//! the database file, with `fcntl`. The bytes are far after the end of a
//! normal database, and no program reads or writes them.
//!
//! A POSIX lock belongs to the process, not to one open file. Two handles of
//! one process do not see each other's locks, and the close of any handle of
//! a file drops all locks of the process on that file. So the process keeps
//! one table entry for each file (device and inode). All handles of the file
//! share the entry, its open file and its lock state.

use super::level::Level;
use crate::error::{Error, Result};
use nix::errno::Errno;
use nix::fcntl::{fcntl, FcntlArg};
use nix::libc;
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The pending byte: a read lock on it while a SHARED lock is taken, a write
/// lock on it while a writer takes EXCLUSIVE.
pub const PENDING_BYTE: i64 = 0x4000_0000;
/// The reserved byte: a write lock on it from RESERVED up.
pub const RESERVED_BYTE: i64 = PENDING_BYTE + 1;
/// The first byte of the shared range: a read lock on it for SHARED, a write
/// lock on it for EXCLUSIVE.
pub const SHARED_FIRST: i64 = PENDING_BYTE + 2;
/// The number of bytes of the shared range.
pub const SHARED_SIZE: i64 = 510;
/// The DMS byte of a `-shm` file. Each SQLite connection that has a WAL
/// database open holds a read lock on it.
pub const DMS_BYTE: i64 = 128;

/// The state of one file in this process.
struct Entry {
    key: (u64, u64),
    file: Arc<File>,
    /// The strongest lock that a handle of the process holds.
    level: Level,
    /// The number of handles with SHARED or more.
    shared: usize,
    /// The number of handles that use the entry.
    users: usize,
    /// The number of handles that hold the DMS byte.
    held: usize,
    /// Other open files of the same file. A close would drop the locks, so
    /// they stay open until the entry goes.
    spare: Vec<File>,
}

static TABLE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

fn table() -> MutexGuard<'static, Vec<Entry>> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One handle of a database file, with its own lock level.
#[derive(Debug)]
pub struct Locked {
    key: (u64, u64),
    file: Arc<File>,
    level: Level,
    /// The handle holds the DMS byte.
    holding: bool,
}

/// The kinds of a byte-range lock.
#[derive(Clone, Copy)]
enum Kind {
    Read,
    Write,
    Free,
}

/// Set a lock on `len` bytes from `start`. `Ok(false)` tells that another
/// process holds a lock that conflicts.
fn set(file: &File, kind: Kind, start: i64, len: i64) -> Result<bool> {
    let lock = flock(kind, start, len);
    match fcntl(file, FcntlArg::F_SETLK(&lock)) {
        Ok(_) => Ok(true),
        Err(Errno::EAGAIN | Errno::EACCES) => Ok(false),
        Err(e) => Err(lock_error(e)),
    }
}

/// An error of the operating system for a lock call.
fn lock_error(e: Errno) -> Error {
    Error::Io(format!("cannot lock the database file: {e}"))
}

/// The `l_type` value of `kind`. The cast is needed where the constant is
/// not a `c_short`.
#[allow(clippy::unnecessary_cast)]
fn code(kind: Kind) -> libc::c_short {
    let code = match kind {
        Kind::Read => libc::F_RDLCK,
        Kind::Write => libc::F_WRLCK,
        Kind::Free => libc::F_UNLCK,
    };
    code as libc::c_short
}

/// A lock description for `fcntl`. The casts are needed where `off_t` or
/// `c_short` is not the type of the value.
#[allow(clippy::unnecessary_cast)]
fn flock(kind: Kind, start: i64, len: i64) -> libc::flock {
    libc::flock {
        l_type: code(kind),
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: start as libc::off_t,
        l_len: len as libc::off_t,
        l_pid: 0,
    }
}

fn busy() -> Error {
    Error::Busy("database is locked".to_string())
}

impl Locked {
    /// Add `file` to the table of the process. When the table has the file
    /// already, the handle uses the open file of the table, and `file` stays
    /// open with the entry.
    pub fn join(file: File) -> Result<Locked> {
        let meta = file.metadata()?;
        let key = (meta.dev(), meta.ino());
        let mut table = table();
        let shared = match table.iter_mut().find(|e| e.key == key) {
            Some(entry) => {
                entry.users += 1;
                entry.spare.push(file);
                Arc::clone(&entry.file)
            }
            None => {
                let file = Arc::new(file);
                table.push(Entry {
                    key,
                    file: Arc::clone(&file),
                    level: Level::None,
                    shared: 0,
                    users: 1,
                    held: 0,
                    spare: Vec::new(),
                });
                file
            }
        };
        Ok(Locked {
            key,
            file: shared,
            level: Level::None,
            holding: false,
        })
    }

    /// The open file.
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Take the lock `want` or a stronger one. A lock that another user
    /// holds gives [`Error::Busy`], and the level stays as it was.
    pub fn lock(&mut self, want: Level) -> Result<()> {
        if self.level >= want {
            return Ok(());
        }
        if self.level == Level::None {
            self.take_shared()?;
        }
        match want {
            Level::Reserved => self.take_reserved(),
            Level::Exclusive => self.take_exclusive(),
            _ => Ok(()),
        }
    }

    fn take_shared(&mut self) -> Result<()> {
        let mut table = table();
        let entry = entry(&mut table, self.key);
        if entry.level == Level::Exclusive {
            return Err(busy());
        }
        if entry.level == Level::None {
            // The read lock on the pending byte stops a SHARED lock while a
            // writer waits for EXCLUSIVE.
            if !set(&self.file, Kind::Read, PENDING_BYTE, 1)? {
                return Err(busy());
            }
            let got = set(&self.file, Kind::Read, SHARED_FIRST, SHARED_SIZE);
            let _ = set(&self.file, Kind::Free, PENDING_BYTE, 1);
            if !got? {
                return Err(busy());
            }
            entry.level = Level::Shared;
        }
        entry.shared += 1;
        self.level = Level::Shared;
        Ok(())
    }

    fn take_reserved(&mut self) -> Result<()> {
        let mut table = table();
        let entry = entry(&mut table, self.key);
        if entry.level > Level::Shared || !set(&self.file, Kind::Write, RESERVED_BYTE, 1)? {
            return Err(busy());
        }
        entry.level = Level::Reserved;
        self.level = Level::Reserved;
        Ok(())
    }

    /// From SHARED or RESERVED: the write lock on the pending byte, then on
    /// the shared range. On a busy result the level goes back.
    fn take_exclusive(&mut self) -> Result<()> {
        let mut table = table();
        let entry = entry(&mut table, self.key);
        if self.level != entry.level || entry.shared > 1 {
            return Err(busy());
        }
        if !set(&self.file, Kind::Write, PENDING_BYTE, 1)? {
            return Err(busy());
        }
        if !set(&self.file, Kind::Write, SHARED_FIRST, SHARED_SIZE)? {
            let _ = set(&self.file, Kind::Free, PENDING_BYTE, 1);
            return Err(busy());
        }
        entry.level = Level::Exclusive;
        self.level = Level::Exclusive;
        Ok(())
    }

    /// Go down to the level `to`: SHARED keeps the read lock, NONE drops
    /// all locks of this handle.
    pub fn unlock(&mut self, to: Level) {
        if self.level <= to {
            return;
        }
        let mut table = table();
        let entry = entry(&mut table, self.key);
        if self.level > Level::Shared {
            if self.level == Level::Exclusive {
                let _ = set(&self.file, Kind::Read, SHARED_FIRST, SHARED_SIZE);
            }
            // The pending byte and the reserved byte.
            let _ = set(&self.file, Kind::Free, PENDING_BYTE, 2);
            entry.level = Level::Shared;
            self.level = Level::Shared;
        }
        if to == Level::None {
            entry.shared -= 1;
            if entry.shared == 0 {
                let _ = set(&self.file, Kind::Free, 0, 0);
                entry.level = Level::None;
            }
            self.level = Level::None;
        }
    }

    /// Take the write lock on the DMS byte of a `-shm` file: no SQLite
    /// connection of another process has the WAL open, and none can open it
    /// until the handle goes. The lock of another process gives
    /// [`Error::Busy`].
    pub fn hold_dms(&mut self) -> Result<()> {
        let mut table = table();
        let entry = entry(&mut table, self.key);
        if entry.held == 0 && !set(&self.file, Kind::Write, DMS_BYTE, 1)? {
            return Err(busy());
        }
        entry.held += 1;
        self.holding = true;
        Ok(())
    }

    /// True when another handle or another process holds RESERVED or more.
    pub fn reserved_by_other(&self) -> Result<bool> {
        let mut table = table();
        let entry = entry(&mut table, self.key);
        if entry.level > Level::Shared && self.level <= Level::Shared {
            return Ok(true);
        }
        let mut lock = flock(Kind::Write, RESERVED_BYTE, 1);
        fcntl(&*self.file, FcntlArg::F_GETLK(&mut lock)).map_err(lock_error)?;
        Ok(lock.l_type != code(Kind::Free))
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        self.unlock(Level::None);
        let mut table = table();
        let entry = entry(&mut table, self.key);
        if self.holding {
            entry.held -= 1;
            if entry.held == 0 {
                let _ = set(&self.file, Kind::Free, DMS_BYTE, 1);
            }
        }
        entry.users -= 1;
        if entry.users == 0 {
            table.retain(|e| e.key != self.key);
        }
    }
}

/// The entry of `key`. A [`Locked`] keeps its entry in the table.
fn entry(table: &mut [Entry], key: (u64, u64)) -> &mut Entry {
    table
        .iter_mut()
        .find(|e| e.key == key)
        .expect("a handle keeps its table entry")
}
