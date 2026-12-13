//! One connection to a WAL that other programs use at the same time: the
//! read, write and checkpoint steps, with the index in the `-shm` file.
//!
//! The rules of the locks (each one is a byte of the `-shm` file):
//!
//! - A connection holds the DMS byte shared as long as it has the WAL open.
//!   The first connection gets it exclusive, and it makes the old index not
//!   usable before any use.
//! - A reader holds one read mark shared. Mark 0 tells "the database file
//!   only". Each other mark has the number of a frame that is not after the
//!   last frame of the reader: a checkpoint copies no frame after it, and no
//!   writer starts the WAL again while a mark from 1 to 4 is held.
//! - The writer holds the write lock from its first change to its end.
//! - A checkpoint holds the checkpoint lock, and the read mark 0 exclusive
//!   while it changes the database file.
//! - The build of the index holds the write, checkpoint and recover locks.
//!
//! A step that another program disturbs is tried again some times. After that
//! the result is [`Error::Busy`].

use super::file::Storage;
use super::level::ShmByte;
use super::wal::{add_frames, be32, new_header, WalHead, FRAME_HEADER_SIZE};
use super::wal_shm::{wal_content_offset, ShmHeader, ShmIo, WalShm, MARKS, MARK_FREE};
use crate::error::{Error, Result};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

/// The number of times that a step is tried before the result is busy. With
/// the pauses this is some seconds.
const TRIES: u32 = 200;
/// The number of tries with no pause.
const QUICK_TRIES: u32 = 5;
/// The longest pause between two tries, in milliseconds.
const LONGEST_PAUSE: u32 = 25;
/// The number of reads of the header before the index is built.
const HEADER_TRIES: u32 = 3;

/// A `-shm` file with its locks.
pub(super) trait ShmAccess: ShmIo {
    /// Take a shared or an exclusive lock on `byte`. [`Error::Busy`] when
    /// another connection holds it.
    fn lock(&mut self, byte: ShmByte, exclusive: bool) -> Result<()>;

    /// Release the lock on `byte`.
    fn unlock(&mut self, byte: ShmByte);

    /// Wait between two tries.
    fn pause(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

impl ShmIo for Box<dyn ShmAccess> {
    fn size(&mut self) -> Result<u64> {
        self.as_mut().size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.as_mut().read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        self.as_mut().write_at(offset, bytes)
    }

    fn grow(&mut self, size: u64) -> Result<()> {
        self.as_mut().grow(size)
    }
}

/// The state of the database that a reader sees.
#[derive(Clone, Copy)]
struct Snapshot {
    header: ShmHeader,
    /// The read mark that the connection holds shared.
    mark: usize,
}

/// How far a checkpoint goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointMode {
    /// Copy the frames that no reader stops.
    Passive,
    /// All frames have to be in the database file after it.
    Full,
    /// Like `Full`, and no reader uses a frame: the next commit starts at the
    /// first frame.
    Restart,
    /// Like `Restart`, and the WAL file is cut to 0 bytes.
    Truncate,
}

/// The result of a checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    /// Another connection stopped a part of the work of the mode.
    pub busy: bool,
    /// The number of frames in the WAL, and how many of them are in the
    /// database file. `None` when another connection runs a checkpoint.
    pub frames: Option<(u32, u32)>,
}

/// A connection to a WAL.
pub(super) struct SharedWal {
    shm: WalShm<Box<dyn ShmAccess>>,
    page_size: u32,
    snapshot: Option<Snapshot>,
    /// The connection holds the write lock.
    writing: bool,
    /// The newest frame of each page, for the frames 1 to `mapped` of the WAL
    /// with the salts `map_salts`.
    map: HashMap<u32, u32>,
    mapped: u32,
    map_salts: [u8; 8],
}

fn busy() -> Error {
    Error::Busy("database is locked".to_string())
}

impl SharedWal {
    /// Connect to the WAL of a database with pages of `page_size`. The caller
    /// has SHARED on the database file, and keeps it as long as the
    /// connection is open: so no other program removes the files.
    pub(super) fn open(shm: Box<dyn ShmAccess>, page_size: u32) -> Result<SharedWal> {
        let mut wal = SharedWal {
            shm: WalShm::new(shm),
            page_size,
            snapshot: None,
            writing: false,
            map: HashMap::new(),
            mapped: 0,
            map_salts: [0; 8],
        };
        wal.again(|wal| {
            if wal.try_lock(ShmByte::DMS, true)? {
                // No other program has the WAL open: what the file has is
                // from a time that can be before a crash.
                wal.shm.invalidate()?;
                wal.shm.io().lock(ShmByte::DMS, false)?;
                return Ok(Some(()));
            }
            Ok(wal.try_lock(ShmByte::DMS, false)?.then_some(()))
        })?;
        Ok(wal)
    }

    /// Run `step` until it gives a result, with a limit.
    fn again<T>(&mut self, mut step: impl FnMut(&mut Self) -> Result<Option<T>>) -> Result<T> {
        for n in 0..TRIES {
            if n >= QUICK_TRIES {
                let time = (n - QUICK_TRIES + 1).min(LONGEST_PAUSE);
                self.shm.io().pause(Duration::from_millis(time.into()));
            }
            if let Some(result) = step(self)? {
                return Ok(result);
            }
        }
        Err(busy())
    }

    /// Take a lock. `false` when another connection has it.
    fn try_lock(&mut self, byte: ShmByte, exclusive: bool) -> Result<bool> {
        match self.shm.io().lock(byte, exclusive) {
            Ok(()) => Ok(true),
            Err(Error::Busy(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Run `step` with the exclusive locks `bytes`, then release them. `None`
    /// when another connection has one of them.
    fn with_locks<T>(
        &mut self,
        bytes: &[ShmByte],
        step: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<Option<T>> {
        let mut result = Ok(None);
        let mut held = 0;
        for byte in bytes {
            match self.try_lock(*byte, true) {
                Ok(true) => held += 1,
                Ok(false) => break,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        if held == bytes.len() {
            result = step(self).map(Some);
        }
        for byte in &bytes[..held] {
            self.shm.io().unlock(*byte);
        }
        result
    }

    // A read.

    /// Start a read: take a read mark and note the state of the WAL. The
    /// read before it ends.
    pub(super) fn begin_read(&mut self, wal: &mut dyn Storage) -> Result<()> {
        self.end_read();
        let snapshot = self.again(|shared| shared.try_read(wal, true))?;
        self.keep(snapshot)
    }

    /// The connection has the mark of `snapshot`: read the page numbers that
    /// are new. On an error the mark is released.
    fn keep(&mut self, snapshot: Snapshot) -> Result<()> {
        self.snapshot = Some(snapshot);
        let result = if snapshot.mark == 0 {
            Ok(())
        } else {
            self.extend_map(&snapshot.header)
        };
        if result.is_err() {
            self.end_read();
        }
        result
    }

    /// True while the connection has a read mark.
    pub(super) fn is_reading(&self) -> bool {
        self.snapshot.is_some()
    }

    /// Change the state that the next commit continues from.
    #[cfg(test)]
    pub(super) fn set_header(&mut self, header: ShmHeader) {
        self.snapshot.as_mut().expect("a read is active").header = header;
    }

    /// Release the read mark.
    pub(super) fn end_read(&mut self) {
        if let Some(snapshot) = self.snapshot.take() {
            self.shm.io().unlock(ShmByte::READ_MARKS[snapshot.mark]);
        }
    }

    /// One try to take a read mark. `None` when another program changed the
    /// state at the same time. With `file_only`, a WAL whose frames are all in
    /// the database file gives the mark 0.
    fn try_read(&mut self, wal: &mut dyn Storage, file_only: bool) -> Result<Option<Snapshot>> {
        let Some(header) = self.shm.read_header_again(HEADER_TRIES)? else {
            self.build(wal)?;
            return Ok(None);
        };
        self.check_page_size(&header)?;
        if file_only
            && self.shm.backfill()? == header.last_frame
            && self.try_lock(ShmByte::READ_MARKS[0], false)?
        {
            return self.check_read(Snapshot { header, mark: 0 }, None);
        }
        // The largest mark that is not after the last frame.
        let mut best = None;
        for mark in 1..MARKS {
            let frame = self.shm.read_mark(mark)?;
            if frame <= header.last_frame && best.is_none_or(|(_, other)| frame > other) {
                best = Some((mark, frame));
            }
        }
        if best.is_none_or(|(_, frame)| frame < header.last_frame) {
            for mark in 1..MARKS {
                let set = |shared: &mut Self| shared.shm.set_read_mark(mark, header.last_frame);
                if self
                    .with_locks(&[ShmByte::READ_MARKS[mark]], set)?
                    .is_some()
                {
                    best = Some((mark, header.last_frame));
                    break;
                }
            }
        }
        let Some((mark, frame)) = best else {
            return Ok(None);
        };
        if !self.try_lock(ShmByte::READ_MARKS[mark], false)? {
            return Ok(None);
        }
        self.check_read(Snapshot { header, mark }, Some(frame))
    }

    /// A WAL with frames has the page size of the database.
    fn check_page_size(&self, header: &ShmHeader) -> Result<()> {
        if header.page_size != self.page_size && header.last_frame > 0 {
            return Err(Error::Corrupt("the WAL changes the page size".into()));
        }
        Ok(())
    }

    /// The connection has just taken the mark of `snapshot`. The mark is good
    /// only when the header, and the value `frame` of the mark, are still the
    /// same: else it is released.
    fn check_read(&mut self, snapshot: Snapshot, frame: Option<u32>) -> Result<Option<Snapshot>> {
        self.shm.io().fence();
        let same = |shared: &mut Self| -> Result<bool> {
            if let Some(frame) = frame {
                if shared.shm.read_mark(snapshot.mark)? != frame {
                    return Ok(false);
                }
            }
            Ok(shared.shm.read_header()? == Some(snapshot.header))
        };
        let result = same(self);
        if !matches!(result, Ok(true)) {
            self.shm.io().unlock(ShmByte::READ_MARKS[snapshot.mark]);
        }
        Ok(result?.then_some(snapshot))
    }

    /// Make the map good for the state `header`. The frames up to the last
    /// one of a WAL with the same salts never change, so only the new ones are
    /// read. The caller has a mark from 1 to 4.
    fn extend_map(&mut self, header: &ShmHeader) -> Result<()> {
        if self.map_salts != header.salts || self.mapped > header.last_frame {
            self.map.clear();
            self.mapped = 0;
            self.map_salts = header.salts;
        }
        let pages = self.shm.pages_of(self.mapped, header.last_frame)?;
        self.map_frames(&pages);
        Ok(())
    }

    /// Add the next frames to the map.
    fn map_frames(&mut self, pages: &[u32]) {
        for page in pages {
            self.mapped += 1;
            self.map.insert(*page, self.mapped);
        }
    }

    /// The offset in the WAL file of the content of `page`. `None` when the
    /// read takes the page from the database file.
    pub(super) fn page_offset(&self, page: u32) -> Option<u64> {
        self.snapshot.filter(|snapshot| snapshot.mark > 0)?;
        let frame = self.map.get(&page)?;
        Some(wal_content_offset(*frame, self.page_size))
    }

    /// The number of frames of the read.
    pub(super) fn last_frame(&self) -> u32 {
        self.snapshot.map_or(0, |s| s.header.last_frame)
    }

    /// The size of the database in pages from the last commit in the WAL. 0
    /// when the WAL has no commit.
    pub(super) fn db_pages(&self) -> u32 {
        self.snapshot
            .filter(|s| s.header.last_frame > 0)
            .map_or(0, |s| s.header.db_pages)
    }

    // The build.

    /// Build the index when it is not good and no other program works on it.
    fn build(&mut self, wal: &mut dyn Storage) -> Result<()> {
        if self.writing {
            return self.build_as_writer(wal, true);
        }
        self.with_locks(&[ShmByte::WRITE], |shared| {
            shared.build_as_writer(wal, true)
        })?;
        Ok(())
    }

    /// The body of [`SharedWal::build`]: the connection has the write lock.
    /// With `checkpoint_lock` false it also has the checkpoint lock.
    fn build_as_writer(&mut self, wal: &mut dyn Storage, checkpoint_lock: bool) -> Result<()> {
        let locks = [ShmByte::CHECKPOINT, ShmByte::RECOVER];
        self.with_locks(&locks[usize::from(!checkpoint_lock)..], |shared| {
            if shared.shm.read_header()?.is_some() {
                // Another program built it.
                return Ok(());
            }
            // A mark that a reader holds keeps its value.
            let mut free = Vec::new();
            let mut result = Ok(());
            let own = shared.snapshot.map(|snapshot| snapshot.mark);
            for mark in (0..MARKS).filter(|mark| Some(*mark) != own) {
                match shared.try_lock(ShmByte::READ_MARKS[mark], true) {
                    Ok(true) => free.push(mark),
                    Ok(false) => {}
                    Err(error) => result = Err(error),
                }
            }
            if result.is_ok() {
                let built = shared.shm.build_for(wal, shared.page_size, &free);
                result = built.map(|_| ());
            }
            for mark in free {
                shared.shm.io().unlock(ShmByte::READ_MARKS[mark]);
            }
            result
        })?;
        Ok(())
    }

    // A write.

    /// Take the write lock: [`Error::Busy`] when another connection has it.
    /// The caller has an active read. `Ok(false)` tells that the read is not
    /// the newest state: a commit came after it. The lock is held then too.
    pub(super) fn begin_write(&mut self) -> Result<bool> {
        self.shm.io().lock(ShmByte::WRITE, true)?;
        self.writing = true;
        let newest = self.shm.read_header()?;
        Ok(newest.is_some() && newest == self.snapshot.map(|s| s.header))
    }

    /// Make the read ready for a commit: it gets a mark from 1 to 4. When
    /// all frames are in the database file and no reader uses the WAL, the
    /// WAL starts again at its first frame. The connection has the write lock
    /// and the newest state. On an error the read stays as it was.
    pub(super) fn prepare_write(&mut self, wal: &mut dyn Storage, random: u32) -> Result<()> {
        let Some(Snapshot { header, mark: 0 }) = self.snapshot else {
            return Ok(());
        };
        if header.last_frame > 0 {
            // The checkpoint lock too: a checkpoint never sees a part of the
            // new start.
            let mut locks = vec![ShmByte::CHECKPOINT];
            locks.extend(&ShmByte::READ_MARKS[1..]);
            let restarted = self.with_locks(&locks, |shared| {
                if shared.shm.backfill()? == header.last_frame {
                    return shared.restart(&header, random);
                }
                Ok(header)
            })?;
            // The content is the same: all of it is in the database file.
            let header = restarted.unwrap_or(header);
            self.snapshot = Some(Snapshot { header, mark: 0 });
        }
        // The mark 0 goes only when the connection has the new one: a
        // transaction that has read must not lose its state.
        let next = self.again(|shared| shared.try_read(wal, false))?;
        let result = self.extend_map(&next.header);
        let unused = if result.is_ok() {
            self.snapshot = Some(next);
            0
        } else {
            next.mark
        };
        self.shm.io().unlock(ShmByte::READ_MARKS[unused]);
        result
    }

    /// Write the index of a WAL that starts again: all frames are in the
    /// database file. The connection has the write and checkpoint locks, and
    /// the marks 1 to 4 exclusive. The checkpoint data goes first: after a
    /// stop between the writes, a number of copied frames that is too small
    /// costs only time, and one that is too large loses commits. Returns the
    /// new header.
    fn restart(&mut self, old: &ShmHeader, random: u32) -> Result<ShmHeader> {
        self.shm.set_backfill(0)?;
        self.shm.set_backfill_attempted(0)?;
        let header = ShmHeader {
            change: old.change.wrapping_add(1),
            page_size: self.page_size,
            last_frame: 0,
            salts: next_salts(&old.salts, random),
            ..*old
        };
        self.shm.write_header(&header)?;
        self.shm.set_read_mark(1, 0)?;
        for mark in 2..MARKS {
            self.shm.set_read_mark(mark, MARK_FREE)?;
        }
        Ok(header)
    }

    /// Append one commit to the WAL: a frame for each page of `pages`, and
    /// the database has `db_pages` pages after it. The connection has the
    /// write lock, and [`SharedWal::prepare_write`] ran. The file is not cut:
    /// an old frame behind the new ones has other salts or a checksum that
    /// does not continue from them.
    pub(super) fn commit(
        &mut self,
        wal: &mut dyn Storage,
        pages: &[(u32, Vec<u8>)],
        db_pages: u32,
        random: u32,
    ) -> Result<()> {
        let snapshot = self.snapshot.as_mut().expect("a writer has a read");
        let mut header = snapshot.header;
        let last = u32::try_from(pages.len())
            .ok()
            .and_then(|count| header.last_frame.checked_add(count))
            .ok_or_else(|| Error::Corrupt("the WAL has too many frames".into()))?;
        if header.last_frame == 0 {
            // A program that stopped while it started the WAL again can leave
            // the old number.
            self.shm.set_backfill(0)?;
            header.salts = next_salts(&header.salts, random);
            header.big_endian = false;
            header.page_size = self.page_size;
            let (bytes, sum) = new_header(self.page_size, salts_of(&header.salts));
            header.frame_sum = sum;
            wal.write_at(0, &bytes)?;
            // The new header is safe before a frame that needs it.
            wal.sync()?;
        }
        let head = WalHead {
            big_endian: header.big_endian,
            salts: salts_of(&header.salts),
            sum: header.frame_sum,
        };
        let mut bytes = Vec::new();
        header.frame_sum = add_frames(&mut bytes, &head, pages, db_pages);
        let start = wal_content_offset(header.last_frame + 1, self.page_size) - FRAME_HEADER_SIZE;
        wal.write_at(start, &bytes)?;
        wal.sync()?;
        let numbers: Vec<u32> = pages.iter().map(|(number, _)| *number).collect();
        self.shm.add_frames(header.last_frame + 1, &numbers)?;
        header.last_frame = last;
        header.db_pages = db_pages;
        header.change = header.change.wrapping_add(1);
        self.shm.write_header(&header)?;
        snapshot.header = header;
        if self.map_salts != header.salts {
            self.map.clear();
            self.mapped = 0;
            self.map_salts = header.salts;
        }
        self.map_frames(&numbers);
        Ok(())
    }

    /// Release the write lock.
    pub(super) fn end_write(&mut self) {
        if self.writing {
            self.shm.io().unlock(ShmByte::WRITE);
            self.writing = false;
        }
    }

    // A checkpoint.

    /// Run a checkpoint. It waits for nobody: what another connection stops
    /// is not done, and the result says so. The connection has no active read
    /// and no write lock.
    pub(super) fn checkpoint(
        &mut self,
        mode: CheckpointMode,
        wal: &mut dyn Storage,
        database: &mut dyn Storage,
        random: u32,
    ) -> Result<Checkpoint> {
        let result = self.with_locks(&[ShmByte::CHECKPOINT], |shared| {
            if mode == CheckpointMode::Passive {
                return shared.checkpoint_locked(mode, wal, database, random);
            }
            // The write lock: no commit adds a frame during the checkpoint.
            let full = shared.with_locks(&[ShmByte::WRITE], |shared| {
                shared.checkpoint_locked(mode, wal, database, random)
            })?;
            if let Some(result) = full {
                return Ok(result);
            }
            let passive = CheckpointMode::Passive;
            let result = shared.checkpoint_locked(passive, wal, database, random)?;
            Ok(Checkpoint {
                busy: true,
                ..result
            })
        })?;
        Ok(result.unwrap_or(Checkpoint {
            busy: true,
            frames: None,
        }))
    }

    /// The body of [`SharedWal::checkpoint`]. The connection has the
    /// checkpoint lock, and the write lock when the mode is not PASSIVE.
    fn checkpoint_locked(
        &mut self,
        mode: CheckpointMode,
        wal: &mut dyn Storage,
        database: &mut dyn Storage,
        random: u32,
    ) -> Result<Checkpoint> {
        let (header, done) = self.again(|shared| {
            let Some(header) = shared.shm.read_header_again(HEADER_TRIES)? else {
                if mode == CheckpointMode::Passive {
                    shared.with_locks(&[ShmByte::WRITE], |shared| {
                        shared.build_as_writer(wal, false)
                    })?;
                } else {
                    shared.build_as_writer(wal, false)?;
                }
                return Ok(None);
            };
            let done = shared.copy_what_is_free(&header, wal, database)?;
            Ok(done.map(|done| (header, done)))
        })?;
        let last = header.last_frame;
        let mut result = Checkpoint {
            busy: mode != CheckpointMode::Passive && done < last,
            frames: Some((last, done)),
        };
        let cut = mode == CheckpointMode::Truncate;
        if result.busy || !(cut || mode == CheckpointMode::Restart) {
            return Ok(result);
        }
        // No reader uses a frame: the next commit starts the WAL again.
        let free = self.with_locks(&ShmByte::READ_MARKS[1..], |shared| {
            if cut {
                // The index goes first: it never names a frame that the file
                // does not have.
                shared.restart(&header, random)?;
                if wal.size()? > 0 {
                    wal.set_size(0)?;
                    wal.sync()?;
                }
            }
            Ok(())
        })?;
        result.busy = free.is_none();
        if cut && !result.busy {
            result.frames = Some((0, 0));
        }
        Ok(result)
    }

    /// Copy the frames that no reader stops to the database file. The result
    /// is the number of frames that are in the database file, or `None` when
    /// a writer started the WAL again at the same time. The connection has
    /// the checkpoint lock.
    fn copy_what_is_free(
        &mut self,
        header: &ShmHeader,
        wal: &mut dyn Storage,
        database: &mut dyn Storage,
    ) -> Result<Option<u32>> {
        // The number of copied frames belongs to the header only when no
        // writer started the WAL again between the two reads.
        self.shm.io().fence();
        let done = self.shm.backfill()?;
        self.shm.io().fence();
        if self.shm.read_header()?.map(|now| now.salts) != Some(header.salts) {
            return Ok(None);
        }
        self.check_page_size(header)?;
        // A number after the last frame is damage: copy all frames again.
        let done = if done > header.last_frame { 0 } else { done };
        // The last frame that no reader needs to be absent from the file.
        let mut safe = header.last_frame;
        if done == safe {
            return Ok(Some(done));
        }
        for mark in 1..MARKS {
            let frame = self.shm.read_mark(mark)?;
            if frame >= safe {
                continue;
            }
            let value = if mark == 1 { safe } else { MARK_FREE };
            let set = |shared: &mut Self| shared.shm.set_read_mark(mark, value);
            if self
                .with_locks(&[ShmByte::READ_MARKS[mark]], set)?
                .is_none()
            {
                safe = frame;
            }
        }
        if safe <= done {
            return Ok(Some(done));
        }
        let copied = self.with_locks(&[ShmByte::READ_MARKS[0]], |shared| {
            shared.copy(wal, database, header, done, safe)
        })?;
        Ok(Some(if copied.is_some() { safe } else { done }))
    }

    /// Copy the frames after `done` up to `safe` to the database file: the
    /// newest version of each page. A page with a newer frame after `safe`
    /// waits for the checkpoint of that frame: until then each reader takes it
    /// from the WAL. The connection has the checkpoint lock and the read mark 0
    /// exclusive.
    fn copy(
        &mut self,
        wal: &mut dyn Storage,
        database: &mut dyn Storage,
        header: &ShmHeader,
        done: u32,
        safe: u32,
    ) -> Result<()> {
        let mut newest = BTreeMap::new();
        for (frame, page) in (done + 1..).zip(self.shm.pages_of(done, header.last_frame)?) {
            newest.insert(page, frame);
        }
        database.check_writable()?;
        // The size also opens the file, so the sync has a file.
        if wal.size()? < wal_content_offset(safe, self.page_size) + u64::from(self.page_size) {
            return Err(Error::Corrupt("the WAL file is too short".into()));
        }
        // The frames are safe before the database file changes: another
        // program can commit with no sync.
        wal.sync()?;
        self.shm.set_backfill_attempted(safe)?;
        let mut content = vec![0u8; self.page_size as usize];
        for (page, frame) in newest {
            // A later commit cut the database: the page is not used.
            if frame > safe || page > header.db_pages {
                continue;
            }
            wal.read_at(wal_content_offset(frame, self.page_size), &mut content)?;
            let place = u64::from(page - 1) * u64::from(self.page_size);
            database.write_at(place, &content)?;
        }
        if safe == header.last_frame {
            let size = u64::from(header.db_pages) * u64::from(self.page_size);
            if database.size()? != size {
                database.set_size(size)?;
            }
        }
        database.sync()?;
        self.shm.io().fence();
        self.shm.set_backfill(safe)
    }
}

/// The salts of a WAL header as numbers.
fn salts_of(salts: &[u8; 8]) -> (u32, u32) {
    (be32(salts, 0), be32(salts, 4))
}

/// The salts of the next WAL: the first one counts, the second one is random.
fn next_salts(old: &[u8; 8], random: u32) -> [u8; 8] {
    let mut salts = [0u8; 8];
    let count = salts_of(old).0.wrapping_add(1);
    salts[..4].copy_from_slice(&count.to_be_bytes());
    salts[4..].copy_from_slice(&random.to_be_bytes());
    salts
}
