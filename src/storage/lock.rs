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

// The lock bytes of a `-shm` file are for tests only until the pager uses the
// index of the WAL (issue 330), so the library has no unused code.

/// One lock byte of a `-shm` file. There are nine: the write lock (byte
/// 120), the checkpoint lock (121), the recover lock (122), five read marks
/// (123 to 127) and the DMS byte (128).
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShmByte(usize);

#[cfg(test)]
impl ShmByte {
    /// The write lock: one writer of the WAL.
    pub const WRITE: ShmByte = ShmByte(0);
    /// The checkpoint lock: one checkpoint at a time.
    pub const CHECKPOINT: ShmByte = ShmByte(1);
    /// The recover lock: the build of the index.
    pub const RECOVER: ShmByte = ShmByte(2);
    /// The read marks. A reader holds one of them shared.
    pub const READ_MARKS: [ShmByte; 5] =
        [ShmByte(3), ShmByte(4), ShmByte(5), ShmByte(6), ShmByte(7)];
    /// The DMS byte: a program that has the WAL open holds it shared.
    pub const DMS: ShmByte = ShmByte(8);

    /// The offset of the byte in the `-shm` file.
    pub fn offset(self) -> i64 {
        SHM_FIRST + self.0 as i64
    }
}

/// The offset of the first lock byte of a `-shm` file.
#[cfg(test)]
const SHM_FIRST: i64 = 120;
/// The number of lock bytes of a `-shm` file.
#[cfg(test)]
const SHM_BYTES: usize = 9;

/// The holders of one lock byte of a `-shm` file in this process.
#[cfg(test)]
#[derive(Clone, Copy, Default)]
struct ByteState {
    /// The number of handles with a shared lock.
    shared: usize,
    /// One handle has the exclusive lock.
    exclusive: bool,
}

/// What a handle holds of one lock byte.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Held {
    #[default]
    No,
    Shared,
    Exclusive,
}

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
    /// The holders of the lock bytes of a `-shm` file.
    #[cfg(test)]
    bytes: [ByteState; SHM_BYTES],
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
    /// What the handle holds of each lock byte of a `-shm` file.
    #[cfg(test)]
    shm: [Held; SHM_BYTES],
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
                    #[cfg(test)]
                    bytes: [ByteState::default(); SHM_BYTES],
                });
                file
            }
        };
        Ok(Locked {
            key,
            file: shared,
            level: Level::None,
            holding: false,
            #[cfg(test)]
            shm: [Held::No; SHM_BYTES],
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

    /// Take a lock on one byte of a `-shm` file, shared or exclusive. A lock
    /// that another handle or another process holds gives [`Error::Busy`],
    /// and the handle keeps what it had. The handle can go from shared to
    /// exclusive when no other handle holds the byte, and from exclusive to
    /// shared with no time between the two in which the byte is free.
    ///
    /// The process lock is set for the first shared holder, and for the
    /// exclusive holder. It is released with the last holder.
    #[cfg(test)]
    pub fn shm_lock(&mut self, byte: ShmByte, exclusive: bool) -> Result<()> {
        let mut table = table();
        let entry = entry(&mut table, self.key);
        let state = &mut entry.bytes[byte.0];
        let held = self.shm[byte.0];
        if exclusive {
            if held == Held::Exclusive {
                return Ok(());
            }
            let others = state.shared - usize::from(held == Held::Shared);
            if others > 0 || state.exclusive {
                return Err(busy());
            }
            if !set(&self.file, Kind::Write, byte.offset(), 1)? {
                return Err(busy());
            }
            state.shared -= usize::from(held == Held::Shared);
            state.exclusive = true;
            self.shm[byte.0] = Held::Exclusive;
        } else if held == Held::Exclusive {
            // No other process has a lock on the byte now, so this works.
            set(&self.file, Kind::Read, byte.offset(), 1)?;
            (state.exclusive, state.shared) = (false, 1);
            self.shm[byte.0] = Held::Shared;
        } else if held == Held::No {
            if state.exclusive {
                return Err(busy());
            }
            if state.shared == 0 && !set(&self.file, Kind::Read, byte.offset(), 1)? {
                return Err(busy());
            }
            state.shared += 1;
            self.shm[byte.0] = Held::Shared;
        }
        Ok(())
    }

    /// Release the lock of this handle on one byte of a `-shm` file. The
    /// process lock goes with the last holder.
    #[cfg(test)]
    pub fn shm_unlock(&mut self, byte: ShmByte) {
        let mut table = table();
        let entry = entry(&mut table, self.key);
        self.release_shm(entry, byte.0);
    }

    /// Release what this handle holds of the byte `slot`. The caller holds
    /// the table.
    #[cfg(test)]
    fn release_shm(&mut self, entry: &mut Entry, slot: usize) {
        let state = &mut entry.bytes[slot];
        let last = match self.shm[slot] {
            Held::No => return,
            Held::Exclusive => {
                state.exclusive = false;
                true
            }
            Held::Shared => {
                state.shared -= 1;
                state.shared == 0
            }
        };
        self.shm[slot] = Held::No;
        if last {
            let _ = set(&self.file, Kind::Free, SHM_FIRST + slot as i64, 1);
        }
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
        #[cfg(test)]
        for slot in 0..SHM_BYTES {
            self.release_shm(entry, slot);
        }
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
