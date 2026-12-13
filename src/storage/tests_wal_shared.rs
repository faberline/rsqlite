//! Tests of a WAL that some connections use at the same time. Most tests have
//! the files in memory, with a lock table like the one of a real `-shm` file:
//! so a test can stop a connection at each write, and it can run another
//! connection between two steps of the first one. Some tests have real files
//! and the reference `sqlite3` program as the other connection. The tests in
//! `tests/it/wal_shared.rs` use the public interface.

use super::file::{FileStorage, MemStorage, Storage, Trace};
use super::level::{Level, ShmByte};
use super::pager::{Pager, ShmSource};
use super::tests_faulty::{Crash, Rng};
use super::tests_wal::{fill, frame, is_locked_table, wal, wal_database, PAGE};
use super::wal_shared::{Checkpoint, CheckpointMode, SharedWal, ShmAccess};
use super::wal_shm::{ShmFile, ShmHeader, ShmIo, WalShm, MARKS, MARK_FREE};
use crate::error::{Error, Result};
use crate::reference::{self, Sqlite3, TempDir, Val};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// What a test does between two steps of a connection.
type Action = Box<dyn FnOnce()>;

/// The steps of one connection: the calls of its files. It can stop before a
/// write, as a kill of the process does, and it can run an action before a
/// call.
#[derive(Clone, Default)]
struct Steps {
    /// The number of writes that still work. `None` for no limit.
    writes: Rc<Cell<Option<u32>>>,
    /// The write that stops changes the first half of its bytes.
    half: bool,
    /// The number of calls of `lock` that still work, then one gives an
    /// error of the file. `None` for no limit.
    locks: Rc<Cell<Option<u32>>>,
    /// The removal of a file gives an error.
    keep_files: Rc<Cell<bool>>,
    /// The number of the next call, and the action that runs before a call.
    calls: Rc<Cell<u32>>,
    action: Rc<RefCell<Option<(u32, Action)>>>,
}

impl Steps {
    fn stop_after(writes: u32, half: bool) -> Steps {
        Steps {
            writes: Rc::new(Cell::new(Some(writes))),
            half,
            ..Steps::default()
        }
    }

    /// Count one call, and run the action when it is its turn.
    fn call(&self) {
        let now = self.calls.get();
        self.calls.set(now + 1);
        let due = matches!(&*self.action.borrow(), Some((at, _)) if *at == now);
        if due {
            let (_, action) = self.action.borrow_mut().take().unwrap();
            action();
        }
    }

    /// Run `action` before the call `at` from now.
    fn before_call(&self, at: u32, action: Action) {
        self.calls.set(0);
        *self.action.borrow_mut() = Some((at, action));
    }

    /// The number of bytes of a write of `len` bytes that happen. An error
    /// comes after them when the connection stops here.
    fn write(&self, len: usize) -> (usize, Result<()>) {
        self.call();
        let stopped = || Err(Error::Io("the connection stopped".into()));
        match self.writes.get() {
            None => (len, Ok(())),
            Some(0) => (0, stopped()),
            Some(1) if self.half && len > 8 => {
                self.writes.set(Some(0));
                (len / 2, stopped())
            }
            Some(left) => {
                self.writes.set(Some(left - 1));
                (len, Ok(()))
            }
        }
    }

    fn stopped(&self) -> bool {
        self.writes.get() == Some(0)
    }
}

/// A database or WAL file of one connection.
struct SteppedFile(Box<dyn Storage>, Steps);

impl Storage for SteppedFile {
    fn size(&mut self) -> Result<u64> {
        self.0.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.1.call();
        self.0.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let (len, result) = self.1.write(bytes.len());
        if len > 0 {
            self.0.write_at(offset, &bytes[..len])?;
        }
        result
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        self.1.write(0).1?;
        self.0.set_size(size)
    }

    fn remove(&mut self) -> Result<()> {
        self.1.write(0).1?;
        if self.1.keep_files.get() {
            return Err(Error::Io("the file stays".into()));
        }
        self.0.remove()
    }

    fn sync(&mut self) -> Result<()> {
        self.0.sync()
    }

    fn lock_shared(&mut self) -> Result<()> {
        self.0.lock_shared()
    }

    fn lock(&mut self) -> Result<()> {
        self.0.lock()
    }

    fn lock_exclusive(&mut self) -> Result<()> {
        self.1.call();
        self.0.lock_exclusive()
    }

    fn unlock_to_shared(&mut self) {
        self.0.unlock_to_shared();
    }

    fn unlock(&mut self) {
        self.0.unlock();
    }
}

/// The level of each connection that has a lock on the database file.
type Levels = Rc<RefCell<Vec<(u32, Level)>>>;

/// The database file of one connection, with the locks of the file.
struct MemDatabase {
    id: u32,
    file: MemStorage,
    levels: Levels,
    /// See [`World::closes`].
    closes: bool,
}

impl MemDatabase {
    fn set(&mut self, to: Level) {
        let mut levels = self.levels.borrow_mut();
        levels.retain(|(id, _)| *id != self.id);
        if to != Level::None {
            levels.push((self.id, to));
        }
    }

    /// Take `want`. `limit` is the strongest lock that another connection
    /// can have then.
    fn take(&mut self, want: Level, limit: Level) -> Result<()> {
        let levels = self.levels.borrow().clone();
        if levels
            .iter()
            .any(|(id, other)| *id != self.id && *other > limit)
        {
            return Err(Error::Busy("database is locked".into()));
        }
        let own = levels.iter().find(|(id, _)| *id == self.id);
        if own.is_none_or(|(_, level)| *level < want) {
            self.set(want);
        }
        Ok(())
    }
}

impl Storage for MemDatabase {
    fn size(&mut self) -> Result<u64> {
        self.file.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.file.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        self.file.write_at(offset, bytes)
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        self.file.set_size(size)
    }

    fn sync(&mut self) -> Result<()> {
        self.file.sync()
    }

    fn lock_shared(&mut self) -> Result<()> {
        self.take(Level::Shared, Level::Reserved)
    }

    fn lock(&mut self) -> Result<()> {
        self.take(Level::Reserved, Level::Shared)
    }

    fn lock_exclusive(&mut self) -> Result<()> {
        if !self.closes {
            return Err(Error::Busy("database is locked".into()));
        }
        self.take(Level::Exclusive, Level::None)
    }

    fn unlock_to_shared(&mut self) {
        self.set(Level::Shared);
    }

    fn unlock(&mut self) {
        self.set(Level::None);
    }
}

impl Drop for MemDatabase {
    fn drop(&mut self) {
        self.set(Level::None);
    }
}

/// The `-shm` file of one connection.
struct SteppedShm(Box<dyn ShmAccess>, Steps);

impl ShmIo for SteppedShm {
    fn size(&mut self) -> Result<u64> {
        self.0.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.1.call();
        self.0.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let (len, result) = self.1.write(bytes.len());
        if len > 0 {
            self.0.write_at(offset, &bytes[..len])?;
        }
        result
    }

    fn grow(&mut self, size: u64) -> Result<()> {
        self.0.grow(size)
    }
}

impl ShmAccess for SteppedShm {
    fn lock(&mut self, byte: ShmByte, exclusive: bool) -> Result<()> {
        self.1.call();
        if let Some(left) = self.1.locks.get() {
            self.1.locks.set(left.checked_sub(1));
            if left == 0 {
                return Err(Error::Io("the lock failed".into()));
            }
        }
        self.0.lock(byte, exclusive)
    }

    fn unlock(&mut self, byte: ShmByte) {
        self.0.unlock(byte);
    }

    fn pause(&mut self, _time: Duration) {}
}

/// One lock: the connection, the number of the byte, and exclusive or not.
type Held = (u32, usize, bool);

/// A `-shm` file in memory. Each connection has its own number.
struct MemShared {
    id: u32,
    bytes: Rc<RefCell<Vec<u8>>>,
    locks: Rc<RefCell<Vec<Held>>>,
}

impl ShmIo for MemShared {
    fn size(&mut self) -> Result<u64> {
        Ok(self.bytes.borrow().len() as u64)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let bytes = self.bytes.borrow();
        for (k, byte) in buf.iter_mut().enumerate() {
            *byte = bytes.get(offset as usize + k).copied().unwrap_or(0);
        }
        Ok(())
    }

    fn write_at(&mut self, offset: u64, new: &[u8]) -> Result<()> {
        // The file has its blocks before a write into them.
        let start = offset as usize;
        self.bytes.borrow_mut()[start..start + new.len()].copy_from_slice(new);
        Ok(())
    }

    fn grow(&mut self, size: u64) -> Result<()> {
        let mut bytes = self.bytes.borrow_mut();
        if (bytes.len() as u64) < size {
            bytes.resize(size as usize, 0);
        }
        Ok(())
    }
}

impl ShmAccess for MemShared {
    fn lock(&mut self, byte: ShmByte, exclusive: bool) -> Result<()> {
        let mut locks = self.locks.borrow_mut();
        let number = byte.number();
        let against =
            |(id, at, other): &Held| *id != self.id && *at == number && (exclusive || *other);
        if locks.iter().any(against) {
            return Err(Error::Busy("database is locked".into()));
        }
        locks.retain(|(id, at, _)| (*id, *at) != (self.id, number));
        locks.push((self.id, number, exclusive));
        Ok(())
    }

    fn unlock(&mut self, byte: ShmByte) {
        let mine = |(id, at, _): &Held| (*id, *at) == (self.id, byte.number());
        self.locks.borrow_mut().retain(|lock| !mine(lock));
    }
}

impl Drop for MemShared {
    fn drop(&mut self) {
        self.locks.borrow_mut().retain(|(id, ..)| *id != self.id);
    }
}

/// The files of one database in memory. A clone is the same files.
#[derive(Clone, Default)]
struct World {
    db: MemStorage,
    journal: MemStorage,
    wal: MemStorage,
    shm: Rc<RefCell<Vec<u8>>>,
    locks: Rc<RefCell<Vec<Held>>>,
    levels: Levels,
    next: Rc<Cell<u32>>,
    /// The number of database files that were opened.
    opens: Rc<Cell<u32>>,
    /// True: the last connection closes as it should, and copies the WAL.
    /// False: a connection that goes is one of a program that stops, and
    /// another connection always has SHARED.
    closes: bool,
    /// [`World::spoil`] makes the index not good.
    bad_index: bool,
}

impl World {
    /// A database in WAL mode with `pages` pages.
    fn new(pages: u32) -> World {
        World {
            db: MemStorage::new(wal_database(pages)),
            ..World::default()
        }
    }

    fn shm(&self) -> MemShared {
        self.next.set(self.next.get() + 1);
        MemShared {
            id: self.next.get(),
            bytes: self.shm.clone(),
            locks: self.locks.clone(),
        }
    }

    fn try_pager(&self, steps: &Steps) -> Result<Pager> {
        let (world, for_shm) = (self.clone(), steps.clone());
        let database = MemDatabase {
            id: self.opens.replace(self.opens.get() + 1),
            file: self.db.clone(),
            levels: self.levels.clone(),
            closes: self.closes,
        };
        Pager::open_shared(
            Box::new(SteppedFile(Box::new(database), steps.clone())),
            Box::new(SteppedFile(Box::new(self.journal.clone()), steps.clone())),
            Box::new(SteppedFile(Box::new(self.wal.clone()), steps.clone())),
            ShmSource {
                path: PathBuf::new(),
                open: Box::new(move |_| {
                    Ok(Box::new(SteppedShm(Box::new(world.shm()), for_shm.clone())))
                }),
            },
        )
    }

    /// A new connection.
    fn pager(&self) -> Pager {
        self.try_pager(&Steps::default()).unwrap()
    }

    /// Make the header of the index not good, as a writer does that stops
    /// between the two copies, when the test asks for it. A test calls it
    /// after the connections are open: the open of one builds the index.
    fn spoil(&self) {
        if self.bad_index {
            self.shm.borrow_mut()[48 + 16] ^= 1;
        }
    }

    /// The index, for a look at its values.
    fn index(&self) -> WalShm<MemShared> {
        WalShm::new(self.shm())
    }

    fn header(&self) -> ShmHeader {
        self.index().read_header().unwrap().unwrap()
    }

    /// The database file with only its own pages.
    fn file_state(&self) -> Vec<u8> {
        let bytes = self.db.bytes();
        let pages = bytes.chunks(PAGE as usize).skip(1);
        pages.map(|page| page[0]).collect()
    }
}

/// The byte of each page from page 2. Each page has one byte everywhere.
fn pages_of(pager: &mut Pager) -> Result<Vec<u8>> {
    let mut state = Vec::new();
    for number in 2..=pager.page_count() {
        let page = pager.read_page(number)?;
        assert_eq!(page, fill(page[0]), "page {number} is a mix");
        state.push(page[0]);
    }
    Ok(state)
}

/// What a new read sees.
fn read(pager: &mut Pager) -> Result<Vec<u8>> {
    pager.begin_read()?;
    let state = pages_of(pager);
    pager.end_read();
    state
}

/// One transaction that makes the database have the pages `state`.
fn write(pager: &mut Pager, state: &[u8]) -> Result<()> {
    pager.begin()?;
    let result = change(pager, state).and_then(|()| pager.commit());
    pager.rollback();
    result
}

fn change(pager: &mut Pager, state: &[u8]) -> Result<()> {
    if state.len() as u32 + 1 < pager.page_count() {
        let first = pager.read_page(1)?;
        pager.restart_pages()?;
        pager.write_page(1, first)?;
    }
    // The content of a page that is new here is not defined: it is written.
    let old = pager.page_count();
    while pager.page_count() < state.len() as u32 + 1 {
        pager.allocate_page()?;
    }
    for (number, byte) in (2..).zip(state) {
        if number > old || pager.read_page(number)? != fill(*byte) {
            pager.write_page(number, fill(*byte))?;
        }
    }
    Ok(())
}

fn is_busy<T: std::fmt::Debug>(result: &Result<T>) -> bool {
    matches!(result, Err(Error::Busy(m)) if m == "database is locked")
}

// A connection and its locks.

#[test]
fn a_connection_keeps_the_dms_byte_and_a_read_keeps_a_mark() {
    let world = World::new(3);
    let mut one = world.pager();
    let dms = ShmByte::DMS.number();
    let first_mark = ShmByte::READ_MARKS[0].number();
    assert_eq!(*world.locks.borrow(), [(1, dms, false)]);
    // No frame: the database file only, with the mark 0.
    one.begin_read().unwrap();
    let held = world.locks.borrow().clone();
    assert_eq!(held, [(1, dms, false), (1, first_mark, false)]);
    one.end_read();
    write(&mut one, &[7, 8]).unwrap();
    assert_eq!(*world.locks.borrow(), [(1, dms, false)]);
    one.begin_read().unwrap();
    assert_eq!(world.locks.borrow().len(), 2);
    let mark = world.locks.borrow()[1].1 - first_mark;
    assert!(mark > 0);
    let last = world.header().last_frame;
    assert_eq!(world.index().read_mark(mark).unwrap(), last);
    drop(one);
    assert!(world.locks.borrow().is_empty());
}

#[test]
fn a_read_sees_one_state_and_a_second_writer_is_busy() {
    let world = World::new(3);
    let (mut one, mut two) = (world.pager(), world.pager());
    one.begin_read().unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [2, 3]);
    write(&mut two, &[9, 3, 4]).unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [2, 3]);
    one.end_read();
    assert_eq!(read(&mut one).unwrap(), [9, 3, 4]);

    two.begin().unwrap();
    assert!(is_busy(&one.begin()));
    assert_eq!(read(&mut one).unwrap(), [9, 3, 4]);
    two.rollback();
    write(&mut one, &[1]).unwrap();
    assert_eq!(read(&mut two).unwrap(), [1]);
}

#[test]
fn a_change_after_an_old_read_is_busy_and_a_read_of_nothing_is_not() {
    let world = World::new(3);
    let (mut one, mut two) = (world.pager(), world.pager());
    // `one` has read a page: its change would undo the commit of `two`.
    one.begin_read().unwrap();
    one.read_page(2).unwrap();
    write(&mut two, &[5, 5]).unwrap();
    assert!(is_busy(&one.begin()));
    // The read stays, and the write lock is free.
    assert_eq!(pages_of(&mut one).unwrap(), [2, 3]);
    write(&mut two, &[6, 6]).unwrap();
    one.renew_read(true).unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [2, 3]);
    one.renew_read(false).unwrap();
    // `one` has read nothing since the start of this read.
    write(&mut two, &[7, 7]).unwrap();
    write(&mut one, &[7, 1]).unwrap();
    assert_eq!(read(&mut two).unwrap(), [7, 1]);
}

#[test]
fn an_error_at_the_new_read_of_a_writer_ends_the_read() {
    let world = World::new(3);
    let (mut one, mut two) = (world.pager(), world.pager());
    one.begin_read().unwrap();
    write(&mut two, &[5, 5]).unwrap();
    // Page 0 in the index: it is damaged.
    let good = world.shm.borrow().clone();
    world.shm.borrow_mut()[136..140].fill(0);
    assert!(matches!(one.begin(), Err(Error::Corrupt(_))));
    assert_eq!(world.locks.borrow().len(), 2);
    *world.shm.borrow_mut() = good;
    // The pager knows that it has no read: the next one is a new one.
    one.begin_read().unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [5, 5]);
}

#[test]
fn the_five_marks_serve_more_readers_than_marks() {
    let world = World::new(3);
    let mut writer = world.pager();
    let mut readers = Vec::new();
    for k in 0..8u8 {
        write(&mut writer, &[k, 100 + k]).unwrap();
        let mut reader = world.pager();
        reader.begin_read().unwrap();
        readers.push((k, reader));
    }
    for (k, reader) in readers.iter_mut() {
        assert_eq!(pages_of(reader).unwrap(), [*k, 100 + *k]);
    }
    // The readers leave one by one: the checkpoint copies more and more.
    let mut copied = Vec::new();
    while !readers.is_empty() {
        writer.checkpoint_at = 1;
        let next = 50 + readers.len() as u8;
        write(&mut writer, &[next, 0]).unwrap();
        if world.header().last_frame > 0 {
            copied.push(world.index().backfill().unwrap());
        }
        for (k, reader) in readers.iter_mut() {
            assert_eq!(pages_of(reader).unwrap(), [*k, 100 + *k]);
        }
        readers.remove(0);
    }
    assert!(copied.is_sorted(), "{copied:?}");
    assert_eq!(read(&mut writer).unwrap(), [51, 0]);
}

#[test]
fn the_map_grows_with_the_wal_and_starts_again_with_new_salts() {
    let world = World::new(3);
    let (mut one, mut two) = (world.pager(), world.pager());
    for round in 0..4u8 {
        for k in 0..5u8 {
            write(&mut one, &[k, round]).unwrap();
            assert_eq!(read(&mut two).unwrap(), [k, round]);
        }
        let salts = world.header().salts;
        assert_eq!(two.checkpoint_all().unwrap(), Some(11));
        assert_ne!(world.header().salts, salts);
        assert_eq!(world.header().last_frame, 0);
        assert!(world.wal.bytes().is_empty());
        assert_eq!(world.file_state(), [4, round]);
        assert_eq!(read(&mut one).unwrap(), [4, round]);
    }
}

#[test]
fn the_work_of_a_commit_does_not_depend_on_the_length_of_the_wal() {
    let world = World::new(3);
    let steps = Steps::default();
    let mut one = world.try_pager(&steps).unwrap();
    let mut two = world.pager();
    (one.checkpoint_at, two.checkpoint_at) = (u32::MAX, u32::MAX);
    let mut calls = Vec::new();
    for k in 0..400u32 {
        steps.calls.set(0);
        write(&mut one, &[k as u8, 3]).unwrap();
        // A commit of another connection is between two commits.
        write(&mut two, &[k as u8, 4]).unwrap();
        calls.push(steps.calls.get());
    }
    assert!(world.header().last_frame > 1900);
    assert_eq!(calls[3], calls[399], "{calls:?}");
}

#[test]
fn a_connection_with_a_failed_commit_stops_nobody() {
    let world = World::new(3);
    let steps = Steps::default();
    let mut one = world.try_pager(&steps).unwrap();
    let mut two = world.pager();
    one.begin_read().unwrap();
    steps.writes.set(Some(1));
    assert!(matches!(write(&mut one, &[5, 5]), Err(Error::Io(_))));
    steps.writes.set(None);
    assert_eq!(world.locks.borrow().len(), 1);
    for error in [
        one.begin_read(),
        one.begin(),
        one.checkpoint_all().map(|_| ()),
    ] {
        let error = error.unwrap_err().to_string();
        assert!(error.contains("an earlier commit failed"), "{error}");
    }
    write(&mut two, &[6, 6]).unwrap();
    assert!(two.checkpoint_all().unwrap() > Some(0));
    assert_eq!(read(&mut world.pager()).unwrap(), [6, 6]);
}

/// The values of one checkpoint: busy, and the two numbers.
fn values(pager: &mut Pager, mode: CheckpointMode) -> (bool, Option<(u32, u32)>) {
    let result: Checkpoint = pager.checkpoint(mode).unwrap().unwrap();
    (result.busy, result.frames)
}

#[test]
fn a_checkpoint_does_what_the_others_allow() {
    use CheckpointMode::*;
    let world = World::new(3);
    let (mut one, mut two) = (world.pager(), world.pager());
    write(&mut one, &[5, 6]).unwrap();
    // A reader of the newest state stops only the new start of the WAL.
    two.begin_read().unwrap();
    assert_eq!(values(&mut one, Restart), (true, Some((3, 3))));
    assert_eq!(values(&mut one, Truncate), (true, Some((3, 3))));
    assert_eq!(values(&mut one, Full), (false, Some((3, 3))));
    assert_eq!(world.file_state(), [5, 6]);
    // An old reader stops the copy too.
    write(&mut one, &[7, 6]).unwrap();
    assert_eq!(values(&mut one, Full), (true, Some((5, 3))));
    assert_eq!(values(&mut one, Passive), (false, Some((5, 3))));
    two.end_read();
    // A writer stops what needs the write lock, and the copy is done.
    two.begin().unwrap();
    assert_eq!(values(&mut one, Truncate), (true, Some((5, 5))));
    assert_eq!(world.file_state(), [7, 6]);
    two.rollback();
    // Another checkpoint.
    let mut other = world.shm();
    other.lock(ShmByte::CHECKPOINT, true).unwrap();
    for mode in [Passive, Full, Restart, Truncate] {
        assert_eq!(values(&mut one, mode), (true, None));
    }
    other.unlock(ShmByte::CHECKPOINT);
    // Nobody: only TRUNCATE cuts the file.
    let len = world.wal.bytes().len();
    assert_eq!(values(&mut one, Restart), (false, Some((5, 5))));
    assert_eq!(world.wal.bytes().len(), len);
    assert_eq!(values(&mut one, Truncate), (false, Some((0, 0))));
    assert!(world.wal.bytes().is_empty());
    assert_eq!(values(&mut one, Full), (false, Some((0, 0))));

    // A read that has looked at pages keeps its state.
    one.begin_read().unwrap();
    assert_eq!(values(&mut one, Full), (false, Some((0, 0))));
    one.read_page(2).unwrap();
    assert!(is_locked_table(&one.checkpoint(Full)));
}

/// A reader at the newest state keeps the WAL file, and the automatic
/// checkpoint copies all frames. Then each read uses the database file only.
fn all_copied(world: &World, state: &[u8]) {
    let (mut writer, mut reader) = (world.pager(), world.pager());
    write(&mut writer, &[0; 2]).unwrap();
    write(&mut writer, state).unwrap();
    reader.begin_read().unwrap();
    writer.checkpoint_at = 1;
    let mut again = state.to_vec();
    again[0] ^= 1;
    // The reader is before this commit: it limits the copy.
    write(&mut writer, &again).unwrap();
    let last = world.header().last_frame;
    let done = world.index().backfill().unwrap();
    assert!(0 < done && done < last, "{done} of {last}");
    reader.end_read();
    // Now with a reader that has the last state, in a lock of the test.
    let mut shm = world.shm();
    shm.lock(ShmByte::READ_MARKS[4], false).unwrap();
    world.index().set_read_mark(4, last + 2).unwrap();
    write(&mut writer, state).unwrap();
    assert_eq!(world.header().last_frame, last + 2);
    assert_eq!(world.index().backfill().unwrap(), last + 2);
    assert_eq!(world.file_state(), state);
}

#[test]
fn a_writer_starts_the_wal_again_when_all_frames_are_copied() {
    let world = World::new(3);
    let mut idle = world.pager();
    all_copied(&world, &[8, 9]);
    let before = world.header();
    let length = world.wal.bytes().len();
    assert_eq!(read(&mut idle).unwrap(), [8, 9]);

    write(&mut idle, &[8, 1]).unwrap();
    let after = world.header();
    assert_eq!(after.last_frame, 2);
    assert_ne!(after.salts, before.salts);
    assert_eq!(world.index().backfill().unwrap(), 0);
    assert_eq!(world.wal.bytes().len(), length, "the file is not cut");
    assert_eq!(read(&mut world.pager()).unwrap(), [8, 1]);
    // The old frames behind the new ones are not valid.
    drop(idle);
    assert_eq!(read(&mut world.pager()).unwrap(), [8, 1]);
}

#[test]
fn a_reader_of_the_wal_stops_the_new_start() {
    let world = World::new(3);
    let mut idle = world.pager();
    all_copied(&world, &[8, 9]);
    let last = world.header().last_frame;
    // A reader that uses the frames, because a checkpoint has the mark 0.
    let mut other = world.shm();
    other.lock(ShmByte::READ_MARKS[0], true).unwrap();
    let mut reader = world.pager();
    reader.begin_read().unwrap();
    drop(other);
    write(&mut idle, &[8, 1]).unwrap();
    assert_eq!(world.header().last_frame, last + 2);
    assert_eq!(pages_of(&mut reader).unwrap(), [8, 9]);
    reader.end_read();
    assert_eq!(read(&mut reader).unwrap(), [8, 1]);
}

#[test]
fn a_rollback_after_the_new_start_changes_nothing() {
    let world = World::new(3);
    let mut one = world.pager();
    all_copied(&world, &[8, 9]);
    one.begin().unwrap();
    one.write_page(2, fill(1)).unwrap();
    assert_eq!(world.header().last_frame, 0);
    one.rollback();
    assert_eq!(read(&mut world.pager()).unwrap(), [8, 9]);
    // The same after the end of all connections: the index is built from
    // the old frames, which are in the file still.
    drop(one);
    assert_eq!(read(&mut world.pager()).unwrap(), [8, 9]);
}

#[test]
fn the_number_of_copied_frames_of_a_writer_that_stopped_is_not_used() {
    // Another program stopped between the new header and the new number.
    let world = World::new(3);
    let mut one = world.pager();
    all_copied(&world, &[8, 9]);
    let old = world.index().backfill().unwrap();
    let header = ShmHeader {
        last_frame: 0,
        salts: [9; 8],
        change: 99,
        ..world.header()
    };
    world.index().write_header(&header).unwrap();
    for k in 0..old {
        write(&mut one, &[k as u8, 5]).unwrap();
    }
    assert!(world.header().last_frame > old);
    assert_eq!(world.index().backfill().unwrap(), 0);
    assert_eq!(one.checkpoint_all().unwrap(), Some(world_frames(old)));
    assert_eq!(world.file_state(), [old as u8 - 1, 5]);
}

/// The frames of `count` commits of two pages; the first one has three.
fn world_frames(count: u32) -> u32 {
    2 * count + 1
}

#[test]
fn a_page_size_of_another_database_and_damaged_numbers_give_an_error() {
    let world = World::new(3);
    let mut one = world.pager();
    write(&mut one, &[8, 9]).unwrap();
    let good = world.header();
    let corrupt = |one: &mut Pager| {
        let error = read(one).unwrap_err();
        assert!(matches!(error, Error::Corrupt(_)), "{error}");
        let error = one.checkpoint_all().unwrap_err();
        assert!(matches!(error, Error::Corrupt(_)), "{error}");
    };
    let other = ShmHeader {
        page_size: 1024,
        ..good
    };
    world.index().write_header(&other).unwrap();
    corrupt(&mut one);
    // More frames than the WAL file has.
    let more = ShmHeader {
        last_frame: 4,
        ..good
    };
    world.index().write_header(&more).unwrap();
    world.shm.borrow_mut()[136 + 12] = 2;
    let error = one.checkpoint_all().unwrap_err();
    assert!(matches!(error, Error::Corrupt(_)), "{error}");
    world.index().write_header(&good).unwrap();
    assert_eq!(read(&mut one).unwrap(), [8, 9]);
    // Page 1 in the WAL names another page size.
    let mut bytes = world.wal.bytes();
    bytes[32 + 24 + 16] ^= 6;
    world.wal.clone().write_at(0, &bytes).unwrap();
    assert!(matches!(read(&mut one), Err(Error::Corrupt(_))));
}

#[test]
fn too_many_frames_are_an_error() {
    let world = World::new(3);
    let mut one = world.pager();
    write(&mut one, &[8, 9]).unwrap();
    one.begin().unwrap();
    one.write_page(2, fill(1)).unwrap();
    // The pager reads the last state, so the test changes it in the writer.
    let full = ShmHeader {
        last_frame: u32::MAX,
        ..world.header()
    };
    let mut shared = SharedWal::open(Box::new(world.shm()), PAGE).unwrap();
    one.rollback();
    let mut wal = world.wal.clone();
    shared.begin_read(&mut wal).unwrap();
    shared.set_header(full);
    let error = shared.commit(&mut wal, &[(2, fill(1))], 3, 1).unwrap_err();
    assert!(matches!(error, Error::Corrupt(_)), "{error}");
}

#[test]
fn a_step_that_stays_busy_ends() {
    let world = World::new(3);
    // Another program has the DMS byte exclusive all the time.
    let mut other = world.shm();
    other.lock(ShmByte::DMS, true).unwrap();
    let mut waiting = world.pager();
    assert!(is_busy(&waiting.begin_read()));
    other.lock(ShmByte::DMS, false).unwrap();
    // The index is not good, and another program has the write lock.
    other.lock(ShmByte::WRITE, true).unwrap();
    assert!(is_busy(&waiting.begin_read()));
    other.unlock(ShmByte::WRITE);
    other.lock(ShmByte::RECOVER, true).unwrap();
    assert!(is_busy(&waiting.begin_read()));
    other.unlock(ShmByte::RECOVER);
    assert_eq!(read(&mut waiting).unwrap(), [2, 3]);
    // All marks are held exclusive.
    for mark in ShmByte::READ_MARKS {
        other.lock(mark, true).unwrap();
    }
    assert!(is_busy(&waiting.begin_read()));
    assert!(is_busy(&waiting.checkpoint_all()));
    for mark in &ShmByte::READ_MARKS[1..] {
        other.unlock(*mark);
    }
    // The mark 0 is held by a checkpoint: a read uses another mark.
    assert_eq!(read(&mut waiting).unwrap(), [2, 3]);
    write(&mut waiting, &[4, 4]).unwrap();
    // The automatic checkpoint cannot run, and the commit is good.
    waiting.checkpoint_at = 1;
    write(&mut waiting, &[5, 5]).unwrap();
    assert_eq!(world.index().backfill().unwrap(), 0);
    other.lock(ShmByte::CHECKPOINT, true).unwrap();
    write(&mut waiting, &[6, 6]).unwrap();
    assert_eq!(read(&mut world.pager()).unwrap(), [6, 6]);
}

#[test]
fn an_error_of_each_lock_is_an_error_and_no_lock_stays() {
    type Act = fn(&mut Pager) -> Result<()>;
    let acts: [Act; 4] = [
        |pager| read(pager).map(|_| ()),
        |pager| write(pager, &[7, 7]),
        |pager| pager.checkpoint_all().map(|_| ()),
        // All frames are in the file: the next commit starts the WAL again.
        |pager| {
            pager.checkpoint_at = 1;
            write(pager, &[6, 6]).and_then(|()| write(pager, &[7, 7]))
        },
    ];
    for (k, act) in acts.into_iter().enumerate() {
        for bad_index in [false, true] {
            for locks in 0.. {
                let world = World {
                    bad_index,
                    ..World::new(3)
                };
                let steps = Steps::default();
                let mut one = world.try_pager(&steps).unwrap();
                let mut two = world.pager();
                write(&mut two, &[5, 5]).unwrap();
                world.spoil();
                steps.locks.set(Some(locks));
                let result = act(&mut one);
                let failed = steps.locks.take().is_none();
                let at = format!("act {k}, bad index {bad_index}, lock {locks}: {result:?}");
                // Only the automatic checkpoint gives no error.
                assert!(matches!(result, Ok(()) | Err(Error::Io(_))), "{at}");
                assert!(failed || result.is_ok(), "{at}");
                assert_eq!(world.locks.borrow().len(), 2, "{at}");
                let state = read(&mut two).unwrap();
                let want: &[u8] = match (k, &result) {
                    (1 | 3, Ok(())) => &[7, 7],
                    (3, Err(_)) if state == [6, 6] => &[6, 6],
                    _ => &[5, 5],
                };
                assert_eq!(state, want, "{at}");
                write(&mut one, &[8, 8]).unwrap();
                assert_eq!(read(&mut two).unwrap(), [8, 8], "{at}");
                if !failed {
                    assert!(locks > 0, "{at}");
                    break;
                }
            }
        }
    }
}

#[test]
fn an_index_that_gets_damaged_at_each_moment_is_built_again() {
    type Act = fn(&mut Pager) -> Result<()>;
    let acts: [Act; 2] = [
        |pager| write(pager, &[7, 7]),
        |pager| pager.checkpoint_all().map(|_| ()),
    ];
    for (k, act) in acts.into_iter().enumerate() {
        for call in 0.. {
            let world = World {
                bad_index: true,
                ..World::new(3)
            };
            let steps = Steps::default();
            let mut one = world.try_pager(&steps).unwrap();
            let mut two = world.pager();
            write(&mut two, &[5, 5]).unwrap();
            let other = world.clone();
            steps.before_call(call, Box::new(move || other.spoil()));
            act(&mut one).unwrap();
            let done = steps.action.take().is_some();
            let want = [[7, 7], [5, 5]][k];
            assert_eq!(read(&mut two).unwrap(), want, "act {k}, call {call}");
            assert_eq!(read(&mut world.pager()).unwrap(), want);
            write(&mut two, &[8, 8]).unwrap();
            assert_eq!(read(&mut one).unwrap(), [8, 8], "act {k}, call {call}");
            if done {
                assert!(call > 10);
                break;
            }
        }
    }
}

#[test]
fn a_restart_that_stopped_after_its_first_write_is_not_continued() {
    let world = World::new(3);
    let mut one = world.pager();
    write(&mut one, &[8, 8]).unwrap();
    // A reader stops the cut of the WAL, and all frames are in the file.
    let mut two = world.pager();
    two.begin_read().unwrap();
    let mut other = SharedWal::open(Box::new(world.shm()), PAGE).unwrap();
    let (mut wal, mut db) = (world.wal.clone(), world.db.clone());
    other
        .checkpoint(CheckpointMode::Passive, &mut wal, &mut db, 1)
        .unwrap();
    assert_eq!(world.file_state(), [8, 8]);
    two.end_read();
    one.begin_read().unwrap();
    let last = world.header().last_frame;
    assert_eq!(world.index().backfill().unwrap(), last);
    assert_eq!(one.wal_frames(), Some(last));
    // Another program stopped after it set the number of copied frames to 0.
    world.index().set_backfill(0).unwrap();
    write(&mut one, &[9, 9]).unwrap();
    one.end_read();
    assert!(
        world.header().last_frame > last,
        "the WAL did not start again"
    );
    assert_eq!(read(&mut two).unwrap(), [9, 9]);
    // The index has one block, also through the type that the pager uses.
    let shm = SteppedShm(Box::new(world.shm()), Steps::default());
    let mut index = WalShm::new(Box::new(shm) as Box<dyn ShmAccess>);
    assert_eq!(index.io().size().unwrap(), 32768);
}

#[test]
fn a_switch_to_a_journal_needs_the_only_connection() {
    let dir = TempDir::new("wal-shared-switch");
    let path = dir.file("a.db");
    std::fs::write(&path, wal_database(3)).unwrap();
    let mut one = Pager::open(&path).unwrap();
    let mut two = Pager::open(&path).unwrap();
    assert!(is_busy(&one.set_journal_mode(false)));
    // The error left no lock and no change.
    write(&mut two, &[5, 5]).unwrap();
    assert_eq!(read(&mut one).unwrap(), [5, 5]);
    one.checkpoint_all().unwrap();
    drop(two);
    one.set_journal_mode(false).unwrap();
    // A rollback journal now: a reader stops the commit, not the change.
    let mut two = Pager::open(&path).unwrap();
    two.begin_read().unwrap();
    one.begin().unwrap();
    change(&mut one, &[6, 6]).unwrap();
    assert!(is_busy(&one.commit()));
    assert_eq!(pages_of(&mut two).unwrap(), [5, 5]);
    two.end_read();
    one.commit().unwrap();
    assert_eq!(read(&mut two).unwrap(), [6, 6]);
}

#[test]
fn the_default_pause_waits() {
    let start = std::time::Instant::now();
    World::new(2).shm().pause(Duration::from_millis(2));
    assert!(start.elapsed() >= Duration::from_millis(2));
}

// Stops at each write.

/// Run `act` with a stop after each number of writes, and with the last write
/// cut in the middle. `make` gives the files and the connections that stay.
/// After each stop `check` looks at the result of `act`. Returns the number
/// of writes that the first run with no stop has left room for.
fn each_stop<T>(
    make: impl Fn() -> (World, T),
    act: impl Fn(&mut Pager) -> Result<()>,
    check: impl Fn(&World, T, bool, &str),
) -> u32 {
    let mut half = false;
    loop {
        for writes in 0.. {
            let (world, others) = make();
            let steps = Steps::default();
            let mut pager = world.try_pager(&steps).unwrap();
            world.spoil();
            let steps = Steps { half, ..steps };
            let limited = Steps::stop_after(writes, half);
            steps.writes.set(limited.writes.get());
            let result = act(&mut pager);
            let stopped = steps.stopped();
            drop(pager);
            let name = format!("{writes} writes, half {half}");
            check(&world, others, result.is_ok(), &name);
            if !stopped {
                assert!(writes > 2, "{name}");
                if half {
                    return writes;
                }
                break;
            }
        }
        half = true;
    }
}

/// After a stop: `reader` has an old state, and each new read sees `before`
/// or `after`, and `after` when the step was complete. Then the database
/// works for all connections.
fn assert_works(
    world: &World,
    mut reader: Pager,
    (old, before, after): (&[u8], &[u8], &[u8]),
    complete: bool,
    name: &str,
) {
    assert_eq!(pages_of(&mut reader).unwrap(), old, "{name}: the reader");
    let mut next = world.pager();
    let seen = read(&mut next).unwrap();
    assert!(seen == before || seen == after, "{name}: {seen:?}");
    assert!(!complete || seen == after, "{name}: {seen:?}");
    assert_eq!(pages_of(&mut reader).unwrap(), old, "{name}: the reader");
    // The same files with no live connection: the index is built again.
    let copy = World {
        db: MemStorage::new(world.db.bytes()),
        wal: MemStorage::new(world.wal.bytes()),
        shm: Rc::new(RefCell::new(world.shm.borrow().clone())),
        ..World::default()
    };
    let alone = read(&mut copy.pager()).unwrap();
    assert!(alone == before || alone == after, "{name}: {alone:?}");
    assert!(seen != after || alone == after, "{name}: a commit is lost");

    next.checkpoint_at = 1;
    for k in 0..3 {
        let state = [k, 77, 78];
        write(&mut next, &state).unwrap();
        assert_eq!(read(&mut world.pager()).unwrap(), state, "{name}");
        assert_eq!(pages_of(&mut reader).unwrap(), old, "{name}: the reader");
    }
    reader.end_read();
    assert_eq!(read(&mut reader).unwrap(), [2, 77, 78], "{name}");
    reader.checkpoint_all().unwrap();
    assert_eq!(world.file_state(), [2, 77, 78], "{name}");
}

/// A reader with a read that is active.
fn reader_of(world: &World) -> Pager {
    let mut reader = world.pager();
    reader.begin_read().unwrap();
    reader
}

#[test]
fn a_commit_that_stops_at_any_write() {
    let make = || {
        let world = World::new(3);
        write(&mut world.pager(), &[4, 4]).unwrap();
        let reader = reader_of(&world);
        (world, reader)
    };
    let total = each_stop(
        make,
        |pager| write(pager, &[5, 6, 7]),
        |world, reader, done, name| {
            let states: (&[u8], &[u8], &[u8]) = (&[4, 4], &[4, 4], &[5, 6, 7]);
            assert_works(world, reader, states, done, name);
        },
    );
    // The frames, the page numbers, a hash entry for each of the 4 pages,
    // and the two copies of the header.
    assert_eq!(total - 1, 1 + 1 + 4 + 2);
}

#[test]
fn a_new_start_of_the_wal_that_stops_at_any_write() {
    let make = || {
        let world = World::new(3);
        let keep = world.pager();
        all_copied(&world, &[4, 4]);
        let reader = reader_of(&world);
        drop(keep);
        (world, reader)
    };
    each_stop(
        make,
        |pager| write(pager, &[5, 6, 7]),
        |world, reader, done, name| {
            let states: (&[u8], &[u8], &[u8]) = (&[4, 4], &[4, 4], &[5, 6, 7]);
            assert_works(world, reader, states, done, name);
        },
    );
}

#[test]
fn an_automatic_checkpoint_that_stops_at_any_write() {
    // With a reader of the last state but one, and with one that has the
    // state after it.
    for late in [false, true] {
        let make = || {
            let world = World::new(5);
            let mut writer = world.pager();
            write(&mut writer, &[4, 4, 4, 4]).unwrap();
            if late {
                write(&mut writer, &[5, 4, 4]).unwrap();
            }
            let reader = reader_of(&world);
            (world, reader)
        };
        let old: &[u8] = if late { &[5, 4, 4] } else { &[4, 4, 4, 4] };
        each_stop(
            make,
            |pager| {
                pager.checkpoint_at = 1;
                write(pager, &[5, 6, 7])
            },
            |world, reader, done, name| {
                assert_works(world, reader, (old, old, &[5, 6, 7]), done, name);
            },
        );
    }
}

#[test]
fn a_full_checkpoint_that_stops_at_any_write() {
    let make = || {
        let world = World::new(5);
        let mut idle = world.pager();
        write(&mut idle, &[4, 4, 4, 4]).unwrap();
        write(&mut idle, &[5, 4, 4]).unwrap();
        (world, idle)
    };
    each_stop(
        make,
        |pager| {
            pager
                .checkpoint_all()
                .map(|frames| assert!(frames > Some(0)))
        },
        |world, idle, done, name| {
            let state: &[u8] = &[5, 4, 4];
            if done {
                assert_eq!(world.file_state(), state);
            }
            drop(idle);
            let reader = reader_of(world);
            assert_works(world, reader, (state, state, state), done, name);
        },
    );
}

#[test]
fn a_build_that_stops_at_any_write_with_a_live_reader() {
    let make = || {
        let mut world = World::new(3);
        let mut writer = world.pager();
        write(&mut writer, &[4, 4]).unwrap();
        let reader = reader_of(&world);
        write(&mut writer, &[5, 6, 7]).unwrap();
        // Entries of frames that were never committed.
        let last = world.header().last_frame;
        world.index().add_frames(last + 1, &[2, 3, 9]).unwrap();
        world.bad_index = true;
        (world, reader)
    };
    let total = each_stop(
        make,
        |pager| read(pager).map(|state| assert_eq!(state, [5, 6, 7])),
        |world, reader, done, name| {
            let states: (&[u8], &[u8], &[u8]) = (&[4, 4], &[5, 6, 7], &[5, 6, 7]);
            assert_works(world, reader, states, done, name);
        },
    );
    // The index is not used (2 writes), the data of a checkpoint (2 and the 4
    // marks that are free), the block, and the header. Then the mark of the
    // read.
    assert_eq!(total - 1, 2 + 2 + 4 + 1 + 2 + 1);
}

#[test]
fn the_build_keeps_the_marks_of_readers_and_their_frames() {
    // An index of two blocks and a reader at each of some frames. After each
    // write of the build, the search finds the same frames.
    let page_of = |k: u32| k % 700 + 1;
    let frames: Vec<_> = (1..=4100).map(|k| frame(page_of(k), 700, 1)).collect();
    let mut file = MemStorage::new(wal(false, &frames));
    let world = World::default();
    world.index().build(&mut file, PAGE).unwrap();
    let clean = world.shm.borrow().clone();
    let last = 4100;
    let spilled: Vec<u32> = (0..50).map(|k| 20 + k).collect();
    world.index().add_frames(last + 1, &spilled).unwrap();
    world.index().set_read_mark(2, 4063).unwrap();
    let dirty = world.shm.borrow().clone();
    for writes in 0.. {
        *world.shm.borrow_mut() = dirty.clone();
        let steps = Steps::stop_after(writes, true);
        let stepped = SteppedShm(Box::new(world.shm()), steps.clone());
        let result = WalShm::new(Box::new(stepped) as Box<dyn ShmAccess>).build_for(
            &mut file,
            PAGE,
            &[0, 1, 3, 4],
        );
        let mut index = world.index();
        assert_eq!(index.read_mark(2).unwrap(), 4063);
        for (at, page) in [(4063, 1), (4063, 563), (4063, 564), (4100, 600), (3000, 7)] {
            let want = (1..=at).rev().find(|k| page_of(*k) == page);
            assert_eq!(index.find(at, page).unwrap(), want, "{writes} {page}");
        }
        if !steps.stopped() {
            assert_eq!(result.unwrap().last_frame, last);
            break;
        }
    }
    // The entries are the ones of a build from nothing.
    assert_eq!(world.shm.borrow()[136..32768], clean[136..32768]);
    let table = 32768 + 16384..65536;
    assert_eq!(world.shm.borrow()[table.clone()], clean[table]);
    assert_eq!(world.index().read_mark(1).unwrap(), MARK_FREE);
}

// The close of the last connection, and the end of WAL mode.

/// Files with frames in the WAL. The last connection that goes closes them.
fn closing(state: &[u8]) -> World {
    let mut world = World::new(5);
    write(&mut world.pager(), &[1, 2, 3, 4]).unwrap();
    write(&mut world.pager(), state).unwrap();
    world.closes = true;
    world
}

#[test]
fn the_last_close_copies_the_frames_and_empties_the_wal() {
    let world = closing(&[5, 6]);
    let (one, mut two) = (world.pager(), world.pager());
    let wal = world.wal.bytes();
    drop(one);
    assert_eq!(world.wal.bytes(), wal);
    write(&mut two, &[7, 6, 5]).unwrap();
    // The open transaction is not in the files after the close.
    two.begin_read().unwrap();
    two.begin().unwrap();
    change(&mut two, &[9, 9]).unwrap();
    drop(two);
    assert!(world.wal.bytes().is_empty());
    assert_eq!(world.file_state(), [7, 6, 5]);
    assert!(world.levels.borrow().is_empty());
    assert!(world.locks.borrow().is_empty());
    assert_eq!(read(&mut world.pager()).unwrap(), [7, 6, 5]);
}

/// The files after a step that stopped: all rows are there, the database
/// works, and the next close completes the work.
fn assert_closes(world: &World, state: &[u8], name: &str) {
    assert!(world.levels.borrow().is_empty(), "{name}");
    let mut next = world.pager();
    assert_eq!(read(&mut next).unwrap(), state, "{name}");
    write(&mut next, &[8, 8, 8]).unwrap();
    assert_eq!(read(&mut world.pager()).unwrap(), [8, 8, 8], "{name}");
    drop(next);
    assert!(world.wal.bytes().is_empty(), "{name}");
    assert_eq!(world.file_state(), [8, 8, 8], "{name}");
}

#[test]
fn a_close_or_the_end_of_wal_mode_that_stops_at_any_write_loses_nothing() {
    type Act = fn(&mut Pager) -> Result<()>;
    let acts: [Act; 2] = [
        |pager| read(pager).map(|_| ()),
        |pager| pager.set_journal_mode(false),
    ];
    for (k, act) in acts.into_iter().enumerate() {
        for half in [false, true] {
            for writes in 0.. {
                for bad_index in [false, true] {
                    let world = World {
                        bad_index,
                        ..closing(&[5, 6])
                    };
                    let steps = Steps {
                        half,
                        ..Steps::default()
                    };
                    let mut pager = world.try_pager(&steps).unwrap();
                    world.spoil();
                    steps.writes.set(Some(writes));
                    let result = act(&mut pager);
                    drop(pager);
                    let stopped = steps.stopped();
                    let name = format!("act {k}, {writes} writes, {half}, {bad_index}");
                    assert!(stopped || result.is_ok(), "{name}: {result:?}");
                    if !stopped {
                        assert!(world.wal.bytes().is_empty(), "{name}");
                        assert_eq!(world.file_state(), [5, 6], "{name}");
                        let mode = world.db.bytes()[18];
                        assert_eq!(mode, if k == 1 { 1 } else { 2 }, "{name}");
                    }
                    assert_closes(&world, &[5, 6], &name);
                    if !stopped && bad_index {
                        assert!(writes > 5, "{name}");
                    }
                }
                if writes > 60 {
                    break;
                }
            }
        }
    }
}

#[test]
fn an_error_of_each_lock_in_a_close_or_in_the_end_of_wal_mode() {
    for leave in [false, true] {
        for locks in 0.. {
            let world = closing(&[5, 6]);
            let steps = Steps::default();
            let mut pager = world.try_pager(&steps).unwrap();
            pager.begin_read().unwrap();
            steps.locks.set(Some(locks));
            if leave {
                let result = pager.set_journal_mode(false);
                let failed = steps.locks.take().is_none();
                assert_eq!(result.is_err(), failed, "{locks}: {result:?}");
                if failed {
                    // The connection works, and another one can join it.
                    assert_eq!(read(&mut pager).unwrap(), [5, 6], "{locks}");
                    write(&mut world.pager(), &[4, 4]).unwrap();
                    assert_eq!(read(&mut pager).unwrap(), [4, 4], "{locks}");
                }
                drop(pager);
                if !failed {
                    assert!(locks > 3, "{locks}");
                    break;
                }
                assert_closes(&world, &[4, 4], &format!("lock {locks}"));
            } else {
                drop(pager);
                let failed = steps.locks.take().is_none();
                assert_closes(&world, &[5, 6], &format!("lock {locks}"));
                if !failed {
                    assert!(locks > 2, "{locks}");
                    break;
                }
            }
        }
    }
}

#[test]
fn a_connection_that_comes_during_a_close_loses_no_commit() {
    for leave in [false, true] {
        let mut counts = [0; 2];
        for at in 0.. {
            let world = closing(&[5, 6]);
            let steps = Steps::default();
            let mut pager = world.try_pager(&steps).unwrap();
            let (files, came) = (world.clone(), Rc::new(Cell::new(None)));
            let seen = came.clone();
            steps.before_call(
                at,
                Box::new(move || {
                    let mut late = files.pager();
                    seen.set(Some(write(&mut late, &[7, 7, 7]).is_ok()));
                    // It stays open: else it is the last connection.
                    std::mem::forget(late);
                }),
            );
            if leave {
                let result = pager.set_journal_mode(false);
                assert!(result.is_ok() || is_busy(&result), "{at}: {result:?}");
            }
            drop(pager);
            let Some(written) = came.get() else {
                assert!(at > 5, "{at}");
                break;
            };
            counts[usize::from(written)] += 1;
            let want: &[u8] = if written { &[7, 7, 7] } else { &[5, 6] };
            let name = format!("leave {leave}, call {at}");
            assert_eq!(read(&mut world.pager()).unwrap(), want, "{name}");
        }
        assert!(counts.iter().all(|count| *count > 0), "{counts:?}");
    }
}

#[test]
fn a_passive_checkpoint_copies_no_page_that_has_a_newer_frame() {
    let world = World::new(3);
    let mut one = world.pager();
    write(&mut one, &[5, 6]).unwrap();
    let mut reader = reader_of(&world);
    write(&mut one, &[7, 6]).unwrap();
    assert_eq!(
        values(&mut one, CheckpointMode::Passive),
        (false, Some((5, 3)))
    );
    // Page 2 has a newer frame, page 3 has not.
    assert_eq!(world.file_state(), [2, 6]);
    assert_eq!(pages_of(&mut reader).unwrap(), [5, 6]);
    assert_eq!(read(&mut world.pager()).unwrap(), [7, 6]);
    reader.end_read();
    assert_eq!(
        values(&mut one, CheckpointMode::Passive),
        (false, Some((5, 5)))
    );
    assert_eq!(world.file_state(), [7, 6]);
}

#[test]
fn a_checkpoint_builds_a_damaged_index_again() {
    use CheckpointMode::*;
    for mode in [Passive, Full, Restart, Truncate] {
        let mut builds = 0;
        for at in 0.. {
            let world = World::new(3);
            let steps = Steps::default();
            let mut one = world.try_pager(&steps).unwrap();
            write(&mut one, &[5, 6]).unwrap();
            let files = world.clone();
            let damage = move || files.shm.borrow_mut()[48 + 16] ^= 1;
            steps.before_call(at, Box::new(damage));
            let want = if mode == Truncate { (0, 0) } else { (3, 3) };
            assert_eq!(values(&mut one, mode), (false, Some(want)), "{mode:?} {at}");
            assert_eq!(world.file_state(), [5, 6], "{mode:?} {at}");
            let ran = steps.action.borrow_mut().take().is_none();
            assert_eq!(read(&mut world.pager()).unwrap(), [5, 6], "{mode:?} {at}");
            if !ran {
                break;
            }
            builds += 1;
        }
        assert!(builds > 8, "{builds}");
    }
}

#[test]
fn a_lock_on_a_read_mark_stops_the_end_of_wal_mode() {
    // A program that has a mark and no lock on the database file breaks the
    // rules of the WAL. Its frames stay.
    let world = closing(&[5, 6]);
    let mut other = world.shm();
    other.lock(ShmByte::READ_MARKS[0], false).unwrap();
    let mut one = world.pager();
    assert!(is_busy(&one.set_journal_mode(false)));
    assert_eq!(read(&mut one).unwrap(), [5, 6]);
    drop(one);
    assert!(!world.wal.bytes().is_empty());
    drop(other);
    assert_closes(&world, &[5, 6], "the mark is free");
}

#[test]
fn a_wal_that_cannot_be_removed_keeps_the_database_in_wal_mode() {
    let world = closing(&[5, 6]);
    let steps = Steps::default();
    let mut one = world.try_pager(&steps).unwrap();
    steps.keep_files.set(true);
    let result = one.set_journal_mode(false);
    assert!(matches!(result, Err(Error::Io(_))), "{result:?}");
    assert_eq!(world.db.bytes()[18], 2);
    assert_eq!(read(&mut one).unwrap(), [5, 6]);
    steps.keep_files.set(false);
    one.set_journal_mode(false).unwrap();
    assert_eq!(world.db.bytes()[18], 1);
    assert!(world.wal.bytes().is_empty());
    assert_eq!(read(&mut one).unwrap(), [5, 6]);
}

#[test]
fn a_truncate_never_leaves_an_index_that_names_frames_of_an_empty_wal() {
    let mut looks = 0;
    for at in 0.. {
        let world = World::new(3);
        let steps = Steps::default();
        let mut one = world.try_pager(&steps).unwrap();
        write(&mut one, &[5, 6]).unwrap();
        let (files, ran) = (world.clone(), Rc::new(Cell::new(false)));
        let seen = ran.clone();
        let look = move || {
            seen.set(true);
            if files.wal.bytes().is_empty() {
                assert_eq!(files.header().last_frame, 0);
            }
        };
        steps.before_call(at, Box::new(look));
        one.checkpoint(CheckpointMode::Truncate).unwrap();
        // The last write is the cut of the file.
        if !ran.get() {
            break;
        }
        looks += 1;
    }
    assert!(looks > 10, "{looks}");
    // A stop before the cut: the index has no frame, and the file has some.
    let world = World::new(3);
    write(&mut world.pager(), &[5, 6]).unwrap();
    for writes in 0.. {
        let steps = Steps::stop_after(writes, false);
        let Ok(mut one) = world.try_pager(&steps) else {
            continue;
        };
        let result = one.checkpoint(CheckpointMode::Truncate);
        // A stop between the two copies of the header leaves none.
        let header = world.index().read_header().unwrap();
        let frames = header.map(|header| header.last_frame);
        assert!(
            frames == Some(0) || !world.wal.bytes().is_empty(),
            "{writes}"
        );
        if result.is_ok() {
            break;
        }
    }
}

#[test]
fn a_passive_checkpoint_does_not_build_the_index_of_a_writer() {
    let world = World::new(3);
    write(&mut world.pager(), &[5, 6]).unwrap();
    let mut shared = SharedWal::open(Box::new(world.shm()), PAGE).unwrap();
    let mut writer = world.shm();
    writer.lock(ShmByte::WRITE, true).unwrap();
    world.shm.borrow_mut()[48 + 16] ^= 1;
    let before = world.shm.borrow().clone();
    let (mut wal, mut db) = (world.wal.clone(), world.db.clone());
    let result = shared.checkpoint(CheckpointMode::Passive, &mut wal, &mut db, 1);
    assert!(is_busy(&result), "{result:?}");
    assert_eq!(*world.shm.borrow(), before);
    drop(writer);
    let result = shared.checkpoint(CheckpointMode::Passive, &mut wal, &mut db, 1);
    assert_eq!(result.unwrap().frames, Some((3, 3)));
}

#[test]
fn a_writer_that_starts_the_wal_again_during_a_passive_checkpoint() {
    // sqlite3 does not take the checkpoint lock for a new start. The files
    // change to the ones of a new start with a commit, before each call.
    let mut changes = 0;
    for at in 0.. {
        let world = World::new(5);
        all_copied(&world, &[5, 6, 7, 8]);
        let old = (world.wal.bytes(), world.shm.borrow().clone());
        write(&mut world.pager(), &[9, 6, 7, 8]).unwrap();
        let new = (world.wal.bytes(), world.shm.borrow().clone());
        let put = |world: &World, files: &(Vec<u8>, Vec<u8>)| {
            let mut wal = world.wal.clone();
            wal.set_size(0).unwrap();
            wal.write_at(0, &files.0).unwrap();
            *world.shm.borrow_mut() = files.1.clone();
        };
        put(&world, &old);
        let steps = Steps::default();
        let stepped = SteppedShm(Box::new(world.shm()), steps.clone());
        let mut shared = SharedWal::open(Box::new(stepped), PAGE).unwrap();
        let (files, ran) = (world.clone(), Rc::new(Cell::new(false)));
        let seen = ran.clone();
        let change = move || {
            put(&files, &new);
            seen.set(true);
        };
        steps.before_call(at, Box::new(change));
        let (mut wal, mut db) = (world.wal.clone(), world.db.clone());
        let result = shared.checkpoint(CheckpointMode::Passive, &mut wal, &mut db, 1);
        assert!(result.is_ok(), "{at}: {result:?}");
        drop(shared);
        if !ran.get() {
            break;
        }
        changes += 1;
        let mut next = world.pager();
        assert_eq!(read(&mut next).unwrap(), [9, 6, 7, 8], "{at}");
        next.checkpoint_all().unwrap();
        assert_eq!(world.file_state(), [9, 6, 7, 8], "{at}");
    }
    assert!(changes > 4, "{changes}");
}

// Another connection between two steps.

/// The connection A runs `act`, and the connection B runs `other` before the
/// call k of A, for each k. Then `check` looks at the files. `make` gives the
/// files.
fn each_moment<T: 'static>(
    make: impl Fn() -> World,
    act: impl Fn(&mut Pager) -> T,
    other: impl Fn(&mut Pager) -> Result<()> + Clone + 'static,
    check: impl Fn(&World, T, bool, u32),
) {
    for at in 0.. {
        let world = make();
        let steps = Steps::default();
        let mut pager = world.try_pager(&steps).unwrap();
        let mut second = world.pager();
        world.spoil();
        let done = Rc::new(Cell::new(None));
        let (seen, run) = (done.clone(), other.clone());
        steps.before_call(
            at,
            Box::new(move || seen.set(Some(run(&mut second).is_ok()))),
        );
        let result = act(&mut pager);
        // The action did not run when A had no such call.
        let Some(done) = done.get() else {
            assert!(at > 5, "{at}");
            return;
        };
        drop(pager);
        check(&world, result, done, at);
    }
}

/// The work of the second connection in the tests of two connections.
fn others() -> Vec<fn(&mut Pager) -> Result<()>> {
    vec![
        |two| write(two, &[6, 6, 6]),
        |two| {
            write(two, &[5, 5])?;
            write(two, &[6, 6, 6])
        },
        |two| {
            write(two, &[6, 6, 6])?;
            two.checkpoint_all().map(|_| ())
        },
        // A commit, a checkpoint and the first commit of the next WAL.
        |two| {
            write(two, &[5, 5])?;
            two.checkpoint_all()?;
            write(two, &[6, 6, 6])
        },
        |two| {
            two.checkpoint_all()?;
            write(two, &[6, 6, 6])
        },
        // With the automatic checkpoint at each commit.
        |two| {
            two.checkpoint_at = 1;
            write(two, &[5, 5])?;
            write(two, &[6, 6, 6])
        },
    ]
}

/// The files before the two connections work: with frames, with all frames
/// in the database file, with an empty WAL, and with an index that is not
/// good. The state is `[4, 4]`.
fn starts() -> Vec<fn() -> World> {
    vec![
        || {
            let world = World::new(3);
            write(&mut world.pager(), &[4, 4]).unwrap();
            world
        },
        || {
            // This connection stays: else the index is built again, and no
            // frame counts as copied.
            let world = World::new(3);
            std::mem::forget(world.pager());
            all_copied(&world, &[4, 4]);
            world
        },
        || {
            let world = World::new(3);
            let mut one = world.pager();
            write(&mut one, &[4, 4]).unwrap();
            one.checkpoint_all().unwrap();
            world
        },
        || {
            let mut world = World::new(3);
            write(&mut world.pager(), &[4, 4]).unwrap();
            world.bad_index = true;
            world
        },
    ]
}

#[test]
fn a_read_with_another_connection_at_each_moment_sees_one_state() {
    for start in starts() {
        for other in others() {
            each_moment(
                start,
                |one| {
                    one.begin_read().unwrap();
                    let first = pages_of(one).unwrap();
                    let again = pages_of(one).unwrap();
                    one.end_read();
                    assert_eq!(first, again);
                    (first, read(one).unwrap())
                },
                other,
                |world, (first, _), done, at| {
                    // A checkpoint of B can be busy, its commits are not.
                    let states: [&[u8]; 3] = [&[4, 4], &[5, 5], &[6, 6, 6]];
                    assert!(states.contains(&&first[..]), "{at}: {first:?}");
                    let last = read(&mut world.pager()).unwrap();
                    assert!(!done || last == [6, 6, 6], "{at}: {last:?}");
                },
            );
        }
    }
}

#[test]
fn a_commit_with_another_connection_at_each_moment_loses_nothing() {
    for start in starts() {
        for checkpoint_at in [1, 1000] {
            for other in others() {
                each_moment(
                    start,
                    |one| {
                        one.checkpoint_at = checkpoint_at;
                        // A change of what is there: it must see the newest
                        // state.
                        one.begin()?;
                        let mut state = pages_of(one)?;
                        state.push(9);
                        let result = change(one, &state).and_then(|()| one.commit());
                        one.rollback();
                        result.map(|()| state)
                    },
                    other,
                    |world, result, done, at| {
                        let last = read(&mut world.pager()).unwrap();
                        let state = result.as_ref().unwrap();
                        if done {
                            assert!(
                                matches!(
                                    (&state[..], &last[..]),
                                    ([4, 4, 9] | [5, 5, 9], [6, 6, 6])
                                        | ([6, 6, 6, 9], [6, 6, 6, 9])
                                ),
                                "{at}: {state:?} {last:?}"
                            );
                        } else {
                            assert!(
                                last == *state || last == [5, 5] || last == [6, 6, 6],
                                "{at}: {state:?} {last:?}"
                            );
                        }
                        // And the file has the same after a checkpoint.
                        world.pager().checkpoint_all().unwrap();
                        assert_eq!(world.file_state(), last, "{at}");
                    },
                );
            }
        }
    }
}

#[test]
fn a_checkpoint_with_another_connection_at_each_moment_changes_no_row() {
    for start in starts() {
        for other in others() {
            each_moment(
                start,
                |one| one.checkpoint_all().map(|_| ()),
                other,
                |world, result, done, at| {
                    assert!(result.is_ok() || is_busy(&result), "{at}: {result:?}");
                    let last = read(&mut world.pager()).unwrap();
                    assert!(!done || last == [6, 6, 6], "{at}: {last:?}");
                    let states: [&[u8]; 3] = [&[4, 4], &[5, 5], &[6, 6, 6]];
                    assert!(states.contains(&&last[..]), "{at}: {last:?}");
                    world.pager().checkpoint_all().unwrap();
                    assert_eq!(world.file_state(), last, "{at}");
                },
            );
        }
    }
}

// Random work.

/// One connection of the random test, and what its read has to see.
struct Party {
    pager: Pager,
    sees: Option<Vec<u8>>,
    /// The pages of an open transaction.
    writes: Option<Vec<u8>>,
}

#[test]
fn random_work_of_some_connections_is_like_the_model() {
    let mut counts = [0u32; 6];
    for seed in 0..60 {
        let mut rng = Rng::from_seed(seed);
        let world = World::new(3);
        let mut model = vec![2, 3];
        // The commits that stopped after the last good one, and that no read
        // has seen. The frames of one can be complete in the WAL, so the next
        // build of the index can find it: then the commit is done.
        let mut late: Vec<Vec<u8>> = Vec::new();
        let settle = |model: &mut Vec<u8>, late: &mut Vec<Vec<u8>>| {
            let seen = read(&mut world.pager()).unwrap();
            assert!(seen == *model || late.contains(&seen), "seed {seed}");
            (*model, *late) = (seen, Vec::new());
        };
        let mut parties: Vec<Party> = Vec::new();
        for step in 0..150 {
            if parties.is_empty() {
                settle(&mut model, &mut late);
            }
            let at = rng.below(4);
            if at >= parties.len() {
                let mut pager = world.pager();
                pager.checkpoint_at = [1, 5, 20, 1000][rng.below(4)];
                parties.push(Party {
                    pager,
                    sees: None,
                    writes: None,
                });
                continue;
            }
            let writer = parties.iter().position(|p| p.writes.is_some());
            let others_use = |parties: &[Party]| {
                parties
                    .iter()
                    .enumerate()
                    .any(|(k, p)| k != at && p.sees.is_some())
            };
            let context = format!("seed {seed}, step {step}");
            match rng.below(8) {
                // Open a read, or look again and close it.
                0 | 1 => {
                    let party = &mut parties[at];
                    if party.writes.is_some() {
                        continue;
                    }
                    match party.sees.take() {
                        Some(state) => {
                            assert_eq!(pages_of(&mut party.pager).unwrap(), state, "{context}");
                            party.pager.end_read();
                        }
                        None => {
                            party.pager.begin_read().unwrap();
                            assert_eq!(pages_of(&mut party.pager).unwrap(), model, "{context}");
                            party.sees = Some(model.clone());
                            counts[0] += 1;
                        }
                    }
                }
                // Start a transaction, or end it.
                2..=4 => {
                    let party = &mut parties[at];
                    if let Some(state) = party.writes.take() {
                        if rng.chance(80) {
                            party.pager.commit().unwrap();
                            // A commit with no change writes no frame.
                            if state != model {
                                (model, late) = (state, Vec::new());
                            }
                            counts[1] += 1;
                        } else {
                            party.pager.rollback();
                        }
                        party.pager.end_read();
                        party.sees = None;
                        continue;
                    }
                    let old = party.sees.as_ref().is_some_and(|state| *state != model);
                    let result = party.pager.begin();
                    if writer.is_some() {
                        assert!(is_busy(&result), "{context}");
                        counts[2] += 1;
                        continue;
                    }
                    // A read of a state that came back later can be old too.
                    if result.is_err() {
                        assert!(is_busy(&result) && party.sees.is_some(), "{context}");
                        continue;
                    }
                    assert!(!old, "{context}");
                    let mut state = model.clone();
                    for _ in 0..rng.below(4) {
                        let place = rng.below(state.len());
                        state[place] = rng.below(256) as u8;
                    }
                    match rng.below(6) {
                        0 => state.truncate(1 + rng.below(state.len())),
                        1 | 2 => state.extend((0..rng.below(9)).map(|k| k as u8)),
                        _ => {}
                    }
                    change(&mut party.pager, &state).unwrap();
                    party.writes = Some(state.clone());
                    party.sees = Some(state);
                }
                5 => {
                    if parties[at].sees.is_some() {
                        continue;
                    }
                    let result = parties[at].pager.checkpoint_all();
                    let old = |p: &Party| p.sees.as_ref().is_some_and(|sees| *sees != model);
                    assert!(!parties.iter().any(old) || is_busy(&result), "{context}");
                    // A reader that uses only the database file stops nothing.
                    if !(others_use(&parties) && is_busy(&result)) {
                        result.unwrap();
                        assert_eq!(world.file_state(), model, "{context}");
                        late.clear();
                        counts[3] += 1;
                    }
                }
                // Close the connection.
                6 => {
                    parties.swap_remove(at);
                    counts[4] += 1;
                }
                // A connection that stops somewhere in a commit.
                _ => {
                    let steps = Steps {
                        half: rng.chance(50),
                        ..Steps::default()
                    };
                    let mut pager = world.try_pager(&steps).unwrap();
                    pager.checkpoint_at = [1, 1000][rng.below(2)];
                    steps.writes.set(Some(rng.below(14) as u32));
                    let state: Vec<u8> = (0..1 + rng.below(5)).map(|_| rng.next() as u8).collect();
                    let result = write(&mut pager, &state);
                    drop(pager);
                    if writer.is_some() {
                        assert!(result.is_err(), "{context}");
                        continue;
                    }
                    let seen = read(&mut world.pager()).unwrap();
                    assert!(seen == model || seen == state, "{context}");
                    assert!(result.is_err() || seen == state, "{context}");
                    if seen == state {
                        late.clear();
                    } else {
                        late.push(state);
                    }
                    model = seen;
                    counts[5] += 1;
                }
            }
        }
        drop(parties);
        settle(&mut model, &mut late);
        let mut last = world.pager();
        assert_eq!(read(&mut last).unwrap(), model, "seed {seed}");
        last.checkpoint_all().unwrap();
        assert_eq!(world.file_state(), model, "seed {seed}");
    }
    assert!(counts.iter().all(|count| *count > 50), "{counts:?}");
}

// A loss of power, with a `-shm` file.

#[test]
fn a_loss_of_power_keeps_each_commit_with_any_shm_file() {
    let states: [&[u8]; 5] = [&[4, 4], &[5, 4, 4], &[5, 6], &[7, 6, 6, 6], &[8, 6]];
    for budget in 0.. {
        let crash = Crash::new(&wal_database(3), &[], budget);
        let world = World::default();
        let (db, log) = crash.storages();
        let shared = world.clone();
        let pager = Pager::open_shared(
            db,
            Box::new(MemStorage::default()),
            log,
            ShmSource {
                path: PathBuf::new(),
                open: Box::new(move |_| Ok(Box::new(shared.shm()))),
            },
        );
        let mut pager = pager.unwrap();
        pager.checkpoint_at = 7;
        let mut reader = None;
        let mut sure = 0;
        for (k, state) in states.iter().enumerate() {
            if write(&mut pager, state).is_err() {
                break;
            }
            sure = k + 1;
            // A mark of a reader: so one checkpoint copies all frames, and
            // the next commit starts the WAL again in the same file.
            if k == 2 {
                let mut shm = world.shm();
                shm.lock(ShmByte::READ_MARKS[4], false).unwrap();
                world.index().set_read_mark(4, 1_000_000).unwrap();
                reader = Some(shm);
            }
            if k == 3 {
                reader = None;
            }
        }
        let complete = sure == states.len() && pager.checkpoint_all().is_ok();
        drop((pager, reader));
        let old_shm = world.shm.borrow().clone();
        let mut rng = Rng::from_seed(u64::from(budget));
        let mut images = vec![crash.all(), crash.durable(), crash.unnamed()];
        images.extend((0..20).map(|_| crash.torn(&mut rng)));
        for (n, (db, log)) in images.into_iter().enumerate() {
            let mut noise = old_shm.clone();
            for _ in 0..40 {
                let at = rng.below(noise.len().max(1)).min(200);
                if let Some(byte) = noise.get_mut(at) {
                    *byte = rng.next() as u8;
                }
            }
            let half = old_shm[..old_shm.len() / 2].to_vec();
            for shm in [Vec::new(), old_shm.clone(), half, noise] {
                let after = World {
                    db: MemStorage::new(db.clone()),
                    wal: MemStorage::new(log.clone()),
                    shm: Rc::new(RefCell::new(shm)),
                    ..World::default()
                };
                let seen = read(&mut after.pager()).unwrap();
                let first: &[u8] = &[2, 3];
                let mut good = std::iter::once(&first).chain(&states).skip(sure).take(2);
                assert!(
                    good.any(|state| seen == *state),
                    "budget {budget}, image {n}, {sure} commits: {seen:?}"
                );
            }
        }
        if complete {
            assert!(budget > 20);
            return;
        }
    }
}

// Real files, and the reference program as the other connection.

/// A connection to the files of `path` that counts its steps.
fn stepped_pager(path: &Path, steps: &Steps) -> Pager {
    try_stepped_pager(path, steps).unwrap()
}

fn try_stepped_pager(path: &Path, steps: &Steps) -> Result<Pager> {
    let beside = |suffix: &str| PathBuf::from(format!("{}{suffix}", path.display()));
    let file = |storage: FileStorage| Box::new(SteppedFile(Box::new(storage), steps.clone()));
    let for_shm = steps.clone();
    Pager::open_shared(
        file(FileStorage::open(path).unwrap()),
        Box::new(FileStorage::journal(&beside("-journal"))),
        file(FileStorage::side(&beside("-wal"))),
        ShmSource {
            path: beside("-shm"),
            open: Box::new(move |path| {
                let shm = Box::new(ShmFile::open(path)?);
                Ok(Box::new(SteppedShm(shm, for_shm.clone())))
            }),
        },
    )
}

fn rows(path: &Path) -> Vec<Vec<Val>> {
    reference::query(path, "SELECT a FROM t WHERE a > 0 ORDER BY a;").unwrap()
}

/// rsqlite stops at each write of a commit while a reader of `sqlite3` is
/// open. `prepare` is SQL that the reader runs before its read, and `sql` is
/// the work of rsqlite.
fn stops_beside_sqlite3(prepare: &str, sql: &str, checkpoint_at: u32) {
    let ints =
        |values: &[i64]| -> Vec<Vec<Val>> { values.iter().map(|v| vec![Val::Int(*v)]).collect() };
    for writes in 0.. {
        let dir = TempDir::new("wal-shared-stop");
        let path = dir.file("a.db");
        reference::exec(
            &path,
            "PRAGMA journal_mode = wal; CREATE TABLE t(a); INSERT INTO t VALUES (1);",
        )
        .unwrap();
        let mut reader = Sqlite3::open(&path);
        reader.run(prepare);
        reader.run("BEGIN;");
        assert_eq!(reader.run("SELECT sum(a) FROM t;"), "1\n");

        let steps = Steps::default();
        let mut pager = stepped_pager(&path, &steps);
        pager.checkpoint_at = checkpoint_at;
        let mut mine = crate::db::Database::with_pager(pager);
        steps.writes.set(Some(writes));
        let result = mine.query(sql);
        let stopped = steps.stopped();
        drop(mine);
        let name = format!("{sql}, {writes} writes");

        // The reader sees its state, and then one of the two states.
        assert_eq!(reader.run("SELECT sum(a) FROM t;"), "1\n", "{name}");
        reader.run("COMMIT;");
        let seen = reader.run("SELECT sum(a) FROM t;");
        assert!(seen == "1\n" || seen == "3\n", "{name}: {seen}");
        assert!(result.is_err() || seen == "3\n", "{name}: {seen}");
        assert_eq!(reader.run("INSERT INTO t VALUES (10);"), "", "{name}");
        assert_eq!(reader.run("PRAGMA integrity_check;"), "ok\n", "{name}");
        let mut after = crate::db::Database::open(&path).unwrap();
        after.query("INSERT INTO t VALUES (20)").unwrap();
        drop((reader, after));
        let want = if seen == "1\n" {
            ints(&[1, 10, 20])
        } else {
            ints(&[1, 2, 10, 20])
        };
        assert_eq!(rows(&path), want, "{name}");
        if !stopped {
            result.unwrap();
            assert!(writes > 4);
            return;
        }
    }
}

#[test]
fn a_stop_at_each_write_of_a_commit_beside_a_reader_of_sqlite3() {
    stops_beside_sqlite3("", "INSERT INTO t VALUES (2)", 1000);
}

#[test]
fn a_stop_at_each_write_of_a_new_start_beside_a_reader_of_sqlite3() {
    stops_beside_sqlite3(
        "INSERT INTO t VALUES (0); PRAGMA wal_checkpoint;",
        "INSERT INTO t VALUES (2)",
        1000,
    );
}

#[test]
fn a_stop_at_each_write_of_a_checkpoint_beside_a_reader_of_sqlite3() {
    stops_beside_sqlite3("INSERT INTO t VALUES (0);", "INSERT INTO t VALUES (2)", 1);
}

/// The state of the files before rsqlite starts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Before {
    /// Frames that no checkpoint copied, with a good index.
    Frames,
    /// The same, and a writer stopped between the two copies of the header.
    BadIndex,
    /// The same, and no `-shm` file.
    NoIndex,
}

/// rsqlite stops at each write of `sql` and of its close. `sqlite3` made the
/// frames before and was killed. Then sqlite3 has all rows, and both programs
/// can write.
fn sqlite3_after_stops(before: Before, sql: &str, half: bool) {
    let dir = TempDir::new("wal-stop-alone");
    let first = dir.file("first.db");
    let beside = |path: &Path, suffix: &str| format!("{}{suffix}", path.display());
    let mut other = Sqlite3::open(&first);
    other.run("PRAGMA journal_mode = wal; CREATE TABLE t(a, b);");
    other.run("INSERT INTO t VALUES (1, zeroblob(9000)); UPDATE t SET b = 'x';");
    other.kill();
    let writes_row = sql.starts_with("INSERT");
    for writes in 0.. {
        let path = dir.file(&format!("{writes}.db"));
        std::fs::copy(&first, &path).unwrap();
        std::fs::copy(beside(&first, "-wal"), beside(&path, "-wal")).unwrap();
        let shm = beside(&path, "-shm");
        if before != Before::NoIndex {
            std::fs::copy(beside(&first, "-shm"), &shm).unwrap();
        }
        let steps = Steps {
            half,
            ..Steps::default()
        };
        steps.writes.set(Some(writes));
        // The open builds the index, so it can stop too.
        let pager = try_stepped_pager(&path, &steps);
        let opened = pager.is_ok();
        let result = pager.and_then(|pager| {
            if before == Before::BadIndex {
                let mut bytes = std::fs::read(&shm).unwrap();
                bytes[48 + 16] ^= 1;
                std::fs::write(&shm, bytes).unwrap();
            }
            crate::db::Database::with_pager(pager)
                .query(sql)
                .map(|_| ())
        });
        let stopped = steps.stopped();
        let name = format!("{before:?}, {sql}, {writes} writes, half {half}");
        assert!(opened || stopped, "{name}");

        let mut after = Sqlite3::open(&path);
        let seen = after.run("SELECT sum(a), max(b) FROM t;");
        let (old, new) = ("1|x\n", "3|x\n");
        assert!(seen == old || (writes_row && seen == new), "{name}: {seen}");
        assert!(result.is_err() || !writes_row || seen == new, "{name}");
        assert_eq!(after.run("INSERT INTO t(a) VALUES (10);"), "", "{name}");
        assert_eq!(after.run("PRAGMA integrity_check;"), "ok\n", "{name}");
        let mut mine = crate::db::Database::open(&path).unwrap();
        mine.query("INSERT INTO t(a) VALUES (20)").unwrap();
        drop((after, mine));
        let want = if seen == new { "33|x" } else { "31|x" };
        let rows = reference::run_script(&path, "SELECT sum(a), max(b) FROM t;").unwrap();
        assert_eq!(rows.trim_end(), want, "{name}");
        if !stopped {
            result.unwrap();
            assert!(writes > 8, "{name}");
            return;
        }
    }
}

#[test]
fn sqlite3_has_all_rows_after_a_stop_at_each_write_of_rsqlite() {
    let insert = "INSERT INTO t(a) VALUES (2)";
    let passive = "PRAGMA wal_checkpoint(PASSIVE)";
    let cases = [
        (Before::Frames, insert, false),
        (Before::Frames, passive, true),
        (Before::Frames, "PRAGMA wal_checkpoint(TRUNCATE)", false),
        (Before::Frames, "PRAGMA journal_mode = delete", false),
        (Before::Frames, "PRAGMA journal_mode = delete", true),
        (Before::BadIndex, insert, true),
        (Before::BadIndex, passive, false),
        (Before::NoIndex, insert, false),
    ];
    std::thread::scope(|scope| {
        for (before, sql, half) in cases {
            scope.spawn(move || sqlite3_after_stops(before, sql, half));
        }
    });
}

// The snapshot of a reader in rare orders of the steps.

/// `one` has a read of `[8, 9]` from the database file and cannot start a
/// write now. Its read stays the same, so a commit of another connection is
/// not lost later.
fn assert_keeps_its_read(world: &World, one: &mut Pager, stuck: MemShared) {
    let mut two = world.pager();
    assert!(is_busy(&one.begin()));
    assert_eq!(pages_of(one).unwrap(), [8, 9]);
    drop(stuck);
    write(&mut two, &[5, 5]).unwrap();
    one.renew_read(true).unwrap();
    assert_eq!(pages_of(one).unwrap(), [8, 9]);
    // A change of this old state would undo the commit of `two`.
    assert!(is_busy(&one.begin()));
    one.end_read();
    assert_eq!(read(one).unwrap(), [5, 5]);
    write(one, &[6, 5]).unwrap();
    assert_eq!(read(&mut two).unwrap(), [6, 5]);
}

#[test]
fn a_writer_that_gets_no_mark_keeps_its_read() {
    // An empty WAL: the only good mark is the first one.
    let world = World::new(3);
    let mut one = world.pager();
    write(&mut one, &[8, 9]).unwrap();
    one.checkpoint_all().unwrap();
    one.begin_read().unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [8, 9]);
    let mut stuck = world.shm();
    stuck.lock(ShmByte::READ_MARKS[1], true).unwrap();
    assert_keeps_its_read(&world, &mut one, stuck);

    // A WAL with frames that are all in the database file.
    let world = World::new(3);
    let mut one = world.pager();
    all_copied(&world, &[8, 9]);
    one.begin_read().unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [8, 9]);
    let mut stuck = world.shm();
    for mark in 1..MARKS {
        stuck.lock(ShmByte::READ_MARKS[mark], true).unwrap();
    }
    assert_keeps_its_read(&world, &mut one, stuck);
}

/// The number of read marks that the connection `id` holds.
fn marks_of(world: &World, id: u32) -> usize {
    let first = ShmByte::READ_MARKS[0].number();
    let mine = |held: &&Held| held.0 == id && (first..first + MARKS).contains(&held.1);
    world.locks.borrow().iter().filter(mine).count()
}

#[test]
fn a_writer_with_a_damaged_index_keeps_its_read() {
    let world = World::new(3);
    let mut one = world.pager();
    all_copied(&world, &[8, 9]);
    // Another reader uses the frames, so the WAL does not start again.
    let mut other = world.shm();
    other.lock(ShmByte::READ_MARKS[2], false).unwrap();
    one.begin_read().unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [8, 9]);
    let good = world.shm.borrow().clone();
    world.shm.borrow_mut()[136..140].fill(0);
    assert!(matches!(one.begin(), Err(Error::Corrupt(_))));
    // The connection is the first one of this world.
    assert_eq!(marks_of(&world, 1), 1);
    world.shm.borrow_mut()[136..140].copy_from_slice(&good[136..140]);
    assert_eq!(pages_of(&mut one).unwrap(), [8, 9]);
    write(&mut world.pager(), &[5, 5]).unwrap();
    one.renew_read(true).unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [8, 9]);
    assert!(is_busy(&one.begin()));
}

/// The start of a write after a read of `[8, 9]` with the mark 0. The lock
/// call `lock` gives an error, and `spoil` is the call before which the index
/// gets damaged. Returns the writer, its result, and whether the two things
/// came.
fn begin_with_a_bad_lock(
    world: &World,
    lock: u32,
    spoil: Option<u32>,
) -> (Pager, Result<()>, (bool, bool)) {
    let steps = Steps::default();
    let mut one = world.try_pager(&steps).unwrap();
    all_copied(world, &[8, 9]);
    one.begin_read().unwrap();
    assert_eq!(pages_of(&mut one).unwrap(), [8, 9]);
    if let Some(at) = spoil {
        let files = world.clone();
        let damage = move || files.shm.borrow_mut()[48 + 16] ^= 1;
        steps.before_call(at, Box::new(damage));
    }
    steps.locks.set(Some(lock));
    let begun = one.begin();
    let came = (
        steps.locks.take().is_none(),
        steps.action.borrow_mut().take().is_none(),
    );
    (one, begun, came)
}

#[test]
fn a_write_works_after_an_error_of_a_lock_at_its_start() {
    for lock in 0.. {
        let world = World::new(3);
        let (mut one, begun, (failed, _)) = begin_with_a_bad_lock(&world, lock, None);
        if !failed {
            begun.unwrap();
            // The write lock, five locks of the new start, and the new mark.
            assert!(lock > 6, "{lock}");
            return;
        }
        assert!(matches!(begun, Err(Error::Io(_))), "{lock}: {begun:?}");
        assert_eq!(marks_of(&world, 1), 1, "{lock}");
        assert_eq!(pages_of(&mut one).unwrap(), [8, 9], "{lock}");
        // No other connection has committed: the transaction can write.
        one.begin().unwrap();
        one.write_page(2, fill(7)).unwrap();
        one.commit().unwrap();
        one.end_read();
        assert_eq!(read(&mut world.pager()).unwrap(), [7, 9], "{lock}");
    }
}

#[test]
fn an_error_in_a_build_at_the_start_of_a_write_keeps_the_mark() {
    let mut builds = 0;
    for spoil in 0.. {
        for lock in 0.. {
            let world = World::new(3);
            let (mut one, _, (failed, spoiled)) = begin_with_a_bad_lock(&world, lock, Some(spoil));
            let name = format!("call {spoil}, lock {lock}");
            assert_eq!(marks_of(&world, 1), 1, "{name}");
            assert_eq!(pages_of(&mut one).unwrap(), [8, 9], "{name}");
            builds += u32::from(failed && spoiled);
            if !failed {
                if !spoiled {
                    assert!(builds > 20, "{builds}");
                    return;
                }
                break;
            }
        }
    }
}

#[test]
fn a_build_in_the_start_of_a_write_keeps_the_mark_of_the_writer() {
    for at in 0.. {
        let world = World::new(3);
        let steps = Steps::default();
        let mut one = world.try_pager(&steps).unwrap();
        all_copied(&world, &[8, 9]);
        one.begin_read().unwrap();
        assert_eq!(pages_of(&mut one).unwrap(), [8, 9]);
        let ran = Rc::new(Cell::new(false));
        let (seen, files) = (ran.clone(), world.clone());
        steps.before_call(
            at,
            Box::new(move || {
                files.shm.borrow_mut()[48 + 16] ^= 1;
                seen.set(true);
            }),
        );
        let begun = one.begin();
        assert!(begun.is_ok() || is_busy(&begun), "{at}: {begun:?}");
        assert_eq!(marks_of(&world, 1), 1, "{at}");
        assert_eq!(pages_of(&mut one).unwrap(), [8, 9], "{at}");
        if !ran.get() {
            assert!(at > 10, "{at}");
            return;
        }
    }
}

#[test]
fn a_mark_that_a_checkpoint_changes_before_its_lock_is_not_used() {
    for at in 0.. {
        let world = World::new(4);
        let steps = Steps::default();
        let mut one = world.try_pager(&steps).unwrap();
        let mut writer = world.pager();
        // Four readers hold the marks 1 to 4, all before the last commit.
        let readers: Vec<Pager> = (1..5)
            .map(|k| {
                write(&mut writer, &[k, 3, 4]).unwrap();
                reader_of(&world)
            })
            .collect();
        write(&mut writer, &[5, 3, 4]).unwrap();
        let ran = Rc::new(Cell::new(false));
        let (seen, files) = (ran.clone(), world.clone());
        steps.before_call(
            at,
            Box::new(move || {
                // The readers go, and a checkpoint sets their marks free.
                // The write lock stops the empty WAL after it: the header of
                // the index stays the same.
                drop(readers);
                let mut stop = files.shm();
                stop.lock(ShmByte::WRITE, true).unwrap();
                let mut shared = SharedWal::open(Box::new(files.shm()), PAGE).unwrap();
                let (mut wal, mut db) = (files.wal.clone(), files.db.clone());
                shared
                    .checkpoint(CheckpointMode::Passive, &mut wal, &mut db, 1)
                    .unwrap();
                seen.set(true);
            }),
        );
        one.begin_read().unwrap();
        // Page 4 is in the database file only. This commit changes it, and
        // the checkpoint after it must see the reader.
        writer.checkpoint_at = 1;
        write(&mut writer, &[6, 3, 9]).unwrap();
        assert_eq!(pages_of(&mut one).unwrap(), [5, 3, 4], "{at}");
        if !ran.get() {
            assert!(at > 5, "{at}");
            return;
        }
    }
}

#[test]
fn a_checkpoint_before_a_smaller_database_keeps_the_pages_of_a_reader() {
    let world = World::new(6);
    let mut writer = world.pager();
    write(&mut writer, &[9, 3, 4, 5, 6]).unwrap();
    // The last pages are in the database file only.
    let mut reader = reader_of(&world);
    writer.checkpoint_at = 1;
    write(&mut writer, &[9, 3]).unwrap();
    assert!(world.index().backfill().unwrap() > 0);
    assert_eq!(pages_of(&mut reader).unwrap(), [9, 3, 4, 5, 6]);
    reader.end_read();
    write(&mut writer, &[8, 3]).unwrap();
    assert_eq!(world.file_state(), [8, 3]);
}

#[test]
fn a_number_of_copied_frames_after_the_last_one_is_not_used() {
    let world = World::new(3);
    let mut one = world.pager();
    write(&mut one, &[8, 9]).unwrap();
    world.index().set_backfill(50).unwrap();
    assert_eq!(one.checkpoint_all().unwrap(), Some(world_frames(1)));
    assert_eq!(world.file_state(), [8, 9]);
    assert_eq!(read(&mut one).unwrap(), [8, 9]);
}

// A database file that another program makes.

/// A database file that appears after the first call of `lock_shared`.
struct Appears {
    storage: FileStorage,
    make: Option<Action>,
}

impl Storage for Appears {
    fn size(&mut self) -> Result<u64> {
        self.storage.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.storage.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        self.storage.write_at(offset, bytes)
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        self.storage.set_size(size)
    }

    fn sync(&mut self) -> Result<()> {
        self.storage.sync()
    }

    fn lock_shared(&mut self) -> Result<()> {
        let result = self.storage.lock_shared();
        if let Some(make) = self.make.take() {
            make();
        }
        result
    }
}

#[test]
fn a_connection_to_a_file_that_appears_at_the_lock_has_the_lock() {
    let dir = TempDir::new("wal-shared-appears");
    let path = dir.file("a.db");
    let beside = |suffix: &str| PathBuf::from(format!("{}{suffix}", path.display()));
    let made = path.clone();
    let storage = Appears {
        storage: FileStorage::open(&path).unwrap(),
        make: Some(Box::new(move || {
            std::fs::write(made, wal_database(3)).unwrap();
        })),
    };
    let mut pager = Pager::open_shared(
        Box::new(storage),
        Box::new(FileStorage::journal(&beside("-journal"))),
        Box::new(FileStorage::side(&beside("-wal"))),
        ShmSource {
            path: beside("-shm"),
            open: Box::new(|path| Ok(Box::new(ShmFile::open(path)?))),
        },
    )
    .unwrap();
    // The last program that closes takes EXCLUSIVE and removes the WAL: the
    // connection must stop it, also between two reads.
    let mut other = FileStorage::open(&path).unwrap();
    other.lock_shared().unwrap();
    assert!(is_busy(&other.lock_exclusive()));
    other.unlock();
    write(&mut pager, &[7, 7]).unwrap();
    assert_eq!(read(&mut pager).unwrap(), [7, 7]);
    write(&mut pager, &[8]).unwrap();
    pager.checkpoint_all().unwrap();
    assert_eq!(std::fs::read(&path).unwrap().len(), 2 * PAGE as usize);
    assert_eq!(read(&mut pager).unwrap(), [8]);
}

#[test]
fn a_write_after_a_read_of_no_file_starts_the_read_again() {
    let dir = TempDir::new("wal-shared-unread");
    let mut journal_mode = wal_database(3);
    journal_mode[18..20].fill(1);
    for (name, content) in [("wal.db", wal_database(3)), ("delete.db", journal_mode)] {
        let path = dir.file(name);
        let mut pager = Pager::open(&path).unwrap();
        pager.begin_read().unwrap();
        std::fs::write(&path, content).unwrap();
        // The read has read no page: the write sees the new database.
        pager.begin().unwrap();
        assert_eq!(pages_of(&mut pager).unwrap(), [2, 3], "{name}");
        let mut other = Pager::open(&path).unwrap();
        assert!(is_busy(&other.begin()), "{name}");
        pager.write_page(2, fill(7)).unwrap();
        pager.commit().unwrap();
        pager.end_read();
        assert_eq!(read(&mut other).unwrap(), [7, 3], "{name}");
    }
    // The new file is not a database: there is no read after the error.
    let path = dir.file("text.db");
    let mut pager = Pager::open(&path).unwrap();
    pager.begin_read().unwrap();
    std::fs::write(&path, [b'x'; 1024]).unwrap();
    assert!(matches!(pager.begin(), Err(Error::NotADatabase(_))));
    assert!(matches!(pager.begin_read(), Err(Error::NotADatabase(_))));
    std::fs::write(&path, wal_database(3)).unwrap();
    assert_eq!(read(&mut pager).unwrap(), [2, 3]);
}

#[test]
fn the_wal_is_safe_before_the_steps_that_need_it() {
    let dir = TempDir::new("wal-shared-order");
    let path = dir.file("a.db");
    std::fs::write(&path, wal_database(3)).unwrap();
    let trace = Trace::default();
    let mut pager = Pager::open_traced(&path, &trace).unwrap();
    let calls = || {
        let all = trace.calls.take();
        let main = |call: &String| !call.contains("folder");
        all.into_iter().filter(main).collect::<Vec<_>>()
    };
    calls();
    // The header of the new WAL, then the frames.
    write(&mut pager, &[7, 7]).unwrap();
    let commit = ["wal write", "wal sync", "wal write", "wal sync"];
    assert_eq!(calls(), commit);
    write(&mut pager, &[8, 8]).unwrap();
    assert_eq!(calls(), commit[2..]);
    // Another program can commit with no sync, so the checkpoint has its own.
    pager.checkpoint(CheckpointMode::Truncate).unwrap();
    let calls = calls();
    assert_eq!(calls[..2], ["wal sync", "db write"]);
    let end = ["db sync", "wal set_size", "wal sync"];
    assert_eq!(calls[calls.len() - 3..], end);
}

#[test]
fn a_file_has_locks_after_it_is_made() {
    let dir = TempDir::new("wal-shared-make");
    let path = dir.file("a.db");
    let (mut one, mut two) = (
        FileStorage::open(&path).unwrap(),
        FileStorage::open(&path).unwrap(),
    );
    // No file: nothing to lock, and no call makes it.
    one.lock_exclusive().unwrap();
    two.lock_exclusive().unwrap();
    assert!(!path.exists());
    one.make().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"");
    one.lock_exclusive().unwrap();
    assert!(is_busy(&two.lock_exclusive()));
    // The content of a file that exists stays.
    one.write_at(0, b"abc").unwrap();
    two.make().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"abc");
}
