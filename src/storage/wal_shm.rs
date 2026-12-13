//! The index of the WAL in the `-shm` file: the format, the search, the
//! build and the locks.
//!
//! The format is the "WAL-index" part of the public file format document.
//! Other programs use the same file at the same time, so each access goes
//! through [`ShmIo`]: a read or a write at an offset, with no map of the
//! file. Numbers are in the byte order of the machine. A number that
//! another program can change while this program reads it is read with one
//! call for its aligned 4 bytes. A fence with the order `SeqCst` is between
//! two steps whose order is important.
//!
//! The file has blocks of 32768 bytes. The first block starts with the
//! header and the checkpoint data (136 bytes), then it has the page numbers
//! of 4062 frames, then a hash table of 8192 entries of 2 bytes. Each other
//! block has the page numbers of 4096 frames, then a hash table. An entry of
//! a hash table is the number of a frame in its block, counted from 1. The
//! entry 0 is empty.
//!
//! Each value in the file is untrusted. A damaged file gives an error or no
//! result, never a panic, and each loop has a limit.

#[cfg(unix)]
use super::level::ShmByte;
#[cfg(unix)]
use super::lock::Locked;
use super::wal::{checksum, walk, FRAME_HEADER_SIZE, HEADER_SIZE};
#[cfg(unix)]
use super::wal_shared::ShmAccess;
use super::Storage;
use crate::error::{Error, Result};
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(unix)]
use std::path::Path;
use std::sync::atomic::{fence, Ordering};

/// The size of a block of the file, and the unit of its growth.
pub(super) const BLOCK: u64 = 32768;
/// The format version of the index.
const VERSION: u32 = 3_007_000;
/// The size of one copy of the header.
const COPY: usize = 48;
/// The offset of the second copy of the header.
const SECOND_COPY: u64 = COPY as u64;
/// The offset of the number of frames that are in the database file.
const BACKFILL_AT: u64 = 96;
/// The offset of the first read mark.
const MARKS_AT: u64 = 100;
/// The number of read marks.
pub(super) const MARKS: usize = 5;
/// The value of a read mark that no reader can use.
pub(super) const MARK_FREE: u32 = u32::MAX;
/// The offset of the number of frames that a checkpoint tried to copy.
const ATTEMPTED_AT: u64 = 128;
/// The offset of the first page number.
const PAGES_AT: u64 = 136;
/// The number of frames in the first block, and in each other block.
const FIRST_FRAMES: u32 = 4062;
const FRAMES: u32 = 4096;
/// The offset of the hash table in a block, and its number of entries.
const HASH_AT: u64 = 16384;
const SLOTS: u32 = 8192;
/// The hash of a page is the page number times this number.
const MULTIPLIER: u32 = 383;

/// Read and write the bytes of a `-shm` file. A file is one implementation;
/// the tests have one in memory.
pub(super) trait ShmIo {
    /// The number of bytes.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn size(&mut self) -> Result<u64>;

    /// Fill `buf` with the bytes from `offset`. A byte past the end of the
    /// file reads as 0.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()>;

    /// Write `bytes` at `offset`.
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()>;

    /// Make the file at least `size` bytes. The new bytes are 0. The file
    /// never gets smaller: another program can have it open.
    fn grow(&mut self, size: u64) -> Result<()>;

    /// The order between the steps before and after the call.
    fn fence(&mut self) {
        fence(Ordering::SeqCst);
    }
}

/// A `-shm` file on disk, with its locks.
#[cfg(unix)]
pub(super) struct ShmFile {
    locked: Locked,
}

#[cfg(unix)]
impl ShmFile {
    /// The file at `path`. The file is made when it does not exist.
    pub(super) fn open(path: &Path) -> Result<ShmFile> {
        let mut options = OpenOptions::new();
        let file = options.read(true).write(true).create(true).open(path);
        let file = file.map_err(|e| Error::Io(format!("cannot open {}: {e}", path.display())))?;
        Ok(ShmFile {
            locked: Locked::join(file)?,
        })
    }
}

#[cfg(unix)]
impl ShmAccess for ShmFile {
    /// Take a shared or an exclusive lock on `byte`: [`Error::Busy`] when
    /// another handle or another program holds it. A handle that holds the
    /// byte exclusive can take it shared, and a handle that holds it shared
    /// can take it exclusive when no other handle holds it.
    fn lock(&mut self, byte: ShmByte, exclusive: bool) -> Result<()> {
        self.locked.shm_lock(byte, exclusive)
    }

    /// Release the lock of this handle on `byte`.
    fn unlock(&mut self, byte: ShmByte) {
        self.locked.shm_unlock(byte);
    }
}

#[cfg(unix)]
impl ShmIo for ShmFile {
    fn size(&mut self) -> Result<u64> {
        Ok(self.locked.file().metadata()?.len())
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let n = self
                .locked
                .file()
                .read_at(&mut buf[done..], offset + done as u64)?;
            if n == 0 {
                buf[done..].fill(0);
                break;
            }
            done += n;
        }
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        Ok(self.locked.file().write_all_at(bytes, offset)?)
    }

    fn grow(&mut self, size: u64) -> Result<()> {
        // One zero byte at the end: this never makes the file smaller, also
        // when another program made it longer after the size was read.
        if self.size()? < size {
            self.write_at(size - 1, &[0])?;
        }
        Ok(())
    }
}

/// The state of the WAL that the header tells: a snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ShmHeader {
    /// A number that changes when the WAL starts again.
    pub(super) change: u32,
    /// The page size of the database. It can be 0 when there is no frame.
    pub(super) page_size: u32,
    /// The checksums of the WAL file are big-endian.
    pub(super) big_endian: bool,
    /// The number of the last frame that a reader can use. 0 for none.
    pub(super) last_frame: u32,
    /// The size of the database in pages after the last frame.
    pub(super) db_pages: u32,
    /// The checksum of the last frame, or of the WAL header when no frame.
    pub(super) frame_sum: (u32, u32),
    /// The salts of the WAL header, the bytes as they are in the WAL file.
    pub(super) salts: [u8; 8],
}

impl ShmHeader {
    /// The 48 bytes of one copy: version, 4 unused bytes, change counter,
    /// "initialized", the big-endian mark, the page size (65536 is 1), the
    /// last frame, the database size, the checksum of the last frame, the
    /// salts, and the checksum of these first 40 bytes.
    fn encode(&self) -> [u8; COPY] {
        let mut bytes = [0u8; COPY];
        bytes[0..4].copy_from_slice(&VERSION.to_ne_bytes());
        bytes[8..12].copy_from_slice(&self.change.to_ne_bytes());
        bytes[12] = 1;
        bytes[13] = u8::from(self.big_endian);
        // 65536 does not fit in 2 bytes: it is stored as 1.
        let size = u16::try_from(self.page_size).unwrap_or(1);
        bytes[14..16].copy_from_slice(&size.to_ne_bytes());
        bytes[16..20].copy_from_slice(&self.last_frame.to_ne_bytes());
        bytes[20..24].copy_from_slice(&self.db_pages.to_ne_bytes());
        bytes[24..28].copy_from_slice(&self.frame_sum.0.to_ne_bytes());
        bytes[28..32].copy_from_slice(&self.frame_sum.1.to_ne_bytes());
        bytes[32..40].copy_from_slice(&self.salts);
        let sum = native_sum(&bytes[..40]);
        bytes[40..44].copy_from_slice(&sum.0.to_ne_bytes());
        bytes[44..48].copy_from_slice(&sum.1.to_ne_bytes());
        bytes
    }

    /// The header of one copy. `None` when the copy cannot be used: the
    /// checksum is wrong, the index is not initialized, or the version or
    /// the page size is not one that this program knows. A WAL that never had
    /// a frame can have the page size 0.
    fn decode(bytes: &[u8; COPY]) -> Option<ShmHeader> {
        let word = |at: usize| {
            u32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        if native_sum(&bytes[..40]) != (word(40), word(44)) {
            return None;
        }
        if word(0) != VERSION || bytes[12] == 0 {
            return None;
        }
        let stored = u32::from(u16::from_ne_bytes([bytes[14], bytes[15]]));
        let page_size = if stored == 1 { 65536 } else { stored };
        let good = (512..=65536).contains(&page_size) && page_size.is_power_of_two();
        if !good && (page_size, word(16)) != (0, 0) {
            return None;
        }
        let mut salts = [0u8; 8];
        salts.copy_from_slice(&bytes[32..40]);
        Some(ShmHeader {
            change: word(8),
            page_size,
            big_endian: bytes[13] != 0,
            last_frame: word(16),
            db_pages: word(20),
            frame_sum: (word(24), word(28)),
            salts,
        })
    }
}

/// The checksum of the header: the words are in the byte order of the machine.
fn native_sum(bytes: &[u8]) -> (u32, u32) {
    checksum(cfg!(target_endian = "big"), bytes, (0, 0))
}

/// The block of a frame, and the number of the frame in its block (from 1).
/// `frame` is not 0.
fn locate(frame: u32) -> (u64, u32) {
    if frame <= FIRST_FRAMES {
        (0, frame)
    } else {
        let k = frame - FIRST_FRAMES - 1;
        (u64::from(k / FRAMES) + 1, k % FRAMES + 1)
    }
}

/// The number of frames that a block has room for.
fn capacity(block: u64) -> u32 {
    if block == 0 {
        FIRST_FRAMES
    } else {
        FRAMES
    }
}

/// The number of the first frame of a block, as a wide number: a damaged
/// header can name a block far past the last frame that exists.
#[cfg(test)]
fn first_frame(block: u64) -> u64 {
    if block == 0 {
        1
    } else {
        u64::from(FIRST_FRAMES) + (block - 1) * u64::from(FRAMES) + 1
    }
}

/// The offset of the page number of frame `rel` (from 1) of a block.
fn page_place(block: u64, rel: u32) -> u64 {
    let start = if block == 0 { PAGES_AT } else { block * BLOCK };
    start + 4 * u64::from(rel - 1)
}

/// The offset of the hash table of a block.
fn hash_place(block: u64) -> u64 {
    block * BLOCK + HASH_AT
}

/// The first place of a page in a hash table.
fn first_slot(page: u32) -> u32 {
    page.wrapping_mul(MULTIPLIER) % SLOTS
}

/// The offset of frame `frame` in a WAL file with pages of `page_size`: the
/// offset of its page content. `frame` is not 0.
pub(super) fn wal_content_offset(frame: u32, page_size: u32) -> u64 {
    let size = FRAME_HEADER_SIZE + u64::from(page_size);
    HEADER_SIZE + (u64::from(frame) - 1) * size + FRAME_HEADER_SIZE
}

/// The index of the WAL in a `-shm` file.
pub(super) struct WalShm<S: ShmIo> {
    io: S,
}

impl<S: ShmIo> WalShm<S> {
    /// The index in `io`.
    pub(super) fn new(io: S) -> WalShm<S> {
        WalShm { io }
    }

    /// The file.
    pub(super) fn io(&mut self) -> &mut S {
        &mut self.io
    }

    /// One number of 4 bytes, read with one call. `at` is a multiple of 4.
    fn word(&mut self, at: u64) -> Result<u32> {
        let mut bytes = [0u8; 4];
        self.io.read_at(at, &mut bytes)?;
        Ok(u32::from_ne_bytes(bytes))
    }

    /// Make the file at least `blocks` blocks long.
    fn grow_to(&mut self, blocks: u64) -> Result<()> {
        self.io.grow(blocks * BLOCK)
    }

    /// The number of blocks in the file. A part of a block counts.
    #[cfg(test)]
    fn blocks(&mut self) -> Result<u64> {
        Ok(self.io.size()?.div_ceil(BLOCK))
    }

    // The header.

    /// Read the header once. `None` when the two copies are not equal, the
    /// checksum is wrong or the index is not initialized: a writer is at
    /// work, or the index must be built. The first copy is read, then a
    /// fence, then the second copy.
    pub(super) fn read_header(&mut self) -> Result<Option<ShmHeader>> {
        let mut first = [0u8; COPY];
        self.io.read_at(0, &mut first)?;
        self.io.fence();
        let mut second = [0u8; COPY];
        self.io.read_at(SECOND_COPY, &mut second)?;
        if first != second {
            return Ok(None);
        }
        Ok(ShmHeader::decode(&first))
    }

    /// Read the header, and try again when the read gives `None`, up to
    /// `tries` times. `None` after the last try: the index must be built.
    pub(super) fn read_header_again(&mut self, tries: u32) -> Result<Option<ShmHeader>> {
        for _ in 0..tries {
            if let Some(header) = self.read_header()? {
                return Ok(Some(header));
            }
        }
        Ok(None)
    }

    /// Write the header. The writes before the call (page numbers and hash
    /// entries) come first, then the second copy, then the first copy.
    pub(super) fn write_header(&mut self, header: &ShmHeader) -> Result<()> {
        self.grow_to(1)?;
        let bytes = header.encode();
        self.io.fence();
        self.io.write_at(SECOND_COPY, &bytes)?;
        self.io.fence();
        self.io.write_at(0, &bytes)?;
        self.io.fence();
        Ok(())
    }

    /// Make the header not usable: the next reader builds the index.
    pub(super) fn invalidate(&mut self) -> Result<()> {
        self.grow_to(1)?;
        self.io.write_at(0, &[0u8; COPY])?;
        self.io.fence();
        self.io.write_at(SECOND_COPY, &[0u8; COPY])?;
        self.io.fence();
        Ok(())
    }

    // The checkpoint data.

    /// The number of frames that are in the database file.
    pub(super) fn backfill(&mut self) -> Result<u32> {
        self.word(BACKFILL_AT)
    }

    /// Set the number of frames that are in the database file.
    pub(super) fn set_backfill(&mut self, frames: u32) -> Result<()> {
        self.set_word(BACKFILL_AT, frames)
    }

    /// The number of frames that a checkpoint tried to copy.
    #[cfg(test)]
    pub(super) fn backfill_attempted(&mut self) -> Result<u32> {
        self.word(ATTEMPTED_AT)
    }

    /// Set the number of frames that a checkpoint tried to copy.
    pub(super) fn set_backfill_attempted(&mut self, frames: u32) -> Result<()> {
        self.set_word(ATTEMPTED_AT, frames)
    }

    /// The read mark `mark` (0 to 4).
    pub(super) fn read_mark(&mut self, mark: usize) -> Result<u32> {
        self.word(mark_place(mark)?)
    }

    /// Set the read mark `mark` (0 to 4).
    pub(super) fn set_read_mark(&mut self, mark: usize, frame: u32) -> Result<()> {
        self.set_word(mark_place(mark)?, frame)
    }

    fn set_word(&mut self, at: u64, value: u32) -> Result<()> {
        self.grow_to(1)?;
        self.io.write_at(at, &value.to_ne_bytes())
    }

    // The page numbers and the hash tables.

    /// The page number of frame `frame`. 0 for the frame 0 and for a frame
    /// that the file has no room for.
    #[cfg(test)]
    pub(super) fn page_at(&mut self, frame: u32) -> Result<u32> {
        if frame == 0 {
            return Ok(0);
        }
        let (block, rel) = locate(frame);
        self.word(page_place(block, rel))
    }

    /// The page numbers of the frames after `done` up to `last`. A block is
    /// read with one call: the caller has a lock that keeps these frames, so
    /// no program changes them. [`Error::Corrupt`] when a frame has no page.
    pub(super) fn pages_of(&mut self, done: u32, last: u32) -> Result<Vec<u32>> {
        let mut pages = Vec::new();
        let mut done = done;
        while done < last {
            let (block, rel) = locate(done + 1);
            let count = (capacity(block) - rel + 1).min(last - done);
            let mut bytes = vec![0u8; 4 * count as usize];
            self.io.read_at(page_place(block, rel), &mut bytes)?;
            for number in bytes.as_chunks::<4>().0 {
                let page = u32::from_ne_bytes(*number);
                if page == 0 {
                    return Err(Error::Corrupt("a WAL index frame has no page".into()));
                }
                pages.push(page);
            }
            done += count;
        }
        Ok(pages)
    }

    /// The number of the newest frame of `page` that is not after frame
    /// `last_frame`. `None` when there is none. A result is a frame whose
    /// hash entry and page number agree with `page`. An index that cannot be
    /// right gives [`Error::Corrupt`]: the file is shorter than `last_frame`
    /// needs, an entry is outside its block, or a hash table is full. The
    /// search makes one call for each entry, so the pager has its own map of
    /// the pages, and only tests use this function.
    #[cfg(test)]
    pub(super) fn find(&mut self, last_frame: u32, page: u32) -> Result<Option<u32>> {
        if last_frame == 0 || page == 0 {
            return Ok(None);
        }
        let (top, top_rel) = locate(last_frame);
        if top >= self.blocks()? {
            return Err(Error::Corrupt("the WAL index file is too short".into()));
        }
        for block in (0..=top).rev() {
            let limit = if block == top {
                top_rel
            } else {
                capacity(block)
            };
            if let Some(rel) = self.search(block, limit, page)? {
                let frame = first_frame(block) + u64::from(rel) - 1;
                // The frame is not after `last_frame`: it is in this block
                // and its place is at most `limit`.
                return Ok(Some(frame as u32));
            }
        }
        Ok(None)
    }

    /// The newest place (from 1) in a block with the entry of `page`, not
    /// after `limit`.
    #[cfg(test)]
    fn search(&mut self, block: u64, limit: u32, page: u32) -> Result<Option<u32>> {
        let mut slot = first_slot(page);
        let mut best = None;
        for _ in 0..SLOTS {
            let rel = u32::from(self.slot(block, slot)?);
            if rel == 0 {
                return Ok(best);
            }
            if rel > capacity(block) {
                return Err(Error::Corrupt(
                    "a WAL index entry is outside its block".into(),
                ));
            }
            let newer = best.is_none_or(|b| rel > b);
            if rel <= limit && newer && self.word(page_place(block, rel))? == page {
                best = Some(rel);
            }
            slot = (slot + 1) % SLOTS;
        }
        Err(Error::Corrupt("a WAL index hash table is full".into()))
    }

    /// One entry of the hash table of a block, read with one call for the
    /// aligned 4 bytes that hold it.
    #[cfg(test)]
    fn slot(&mut self, block: u64, slot: u32) -> Result<u16> {
        let at = hash_place(block) + 2 * u64::from(slot);
        let word = self.word(at & !3)?.to_ne_bytes();
        let half = (at & 3) as usize;
        Ok(u16::from_ne_bytes([word[half], word[half + 1]]))
    }

    /// Add the frames `first_frame`, `first_frame + 1` and so on, with the
    /// page numbers `pages`. In each block, the entries of the old frames at
    /// these places and after them are removed first, then the page numbers
    /// go in, then each hash entry. So the caller needs no call to clean the
    /// index, also after a restart of the WAL. The file grows as far as the
    /// frames need. The header is not
    /// written: the caller writes it after the call. The caller has the
    /// write lock.
    pub(super) fn add_frames(&mut self, first_frame: u32, pages: &[u32]) -> Result<()> {
        let end = u32::try_from(pages.len())
            .ok()
            .and_then(|n| first_frame.checked_add(n));
        let end = match end {
            Some(end) if first_frame > 0 => end,
            _ => {
                return Err(Error::Corrupt(
                    "a WAL index frame number is out of range".into(),
                ))
            }
        };
        if pages.is_empty() {
            return Ok(());
        }
        self.grow_to(locate(end - 1).0 + 1)?;
        let (mut next, mut rest) = (first_frame, pages);
        while !rest.is_empty() {
            let (block, rel) = locate(next);
            // A block has room for at least one frame at `rel`: each step
            // takes at least one page, so the loop ends.
            let room = (capacity(block) - rel + 1) as usize;
            let (part, tail) = rest.split_at(room.clamp(1, rest.len()));
            self.add_to_block(block, rel, part)?;
            next += part.len() as u32;
            rest = tail;
        }
        self.io.fence();
        Ok(())
    }

    /// Add `pages` to a block from the place `rel`. First the entries of
    /// the places `rel` and after are removed: they belong to an older WAL
    /// or to a writer that stopped. They are the newest entries of their
    /// chains, so the chains of the older places stay whole, and a reader
    /// with a snapshot before `rel` finds the same frames at each step. For
    /// the place 1 the whole table is cleared with one write.
    fn add_to_block(&mut self, block: u64, rel: u32, pages: &[u32]) -> Result<()> {
        let mut table = vec![0u8; 2 * SLOTS as usize];
        self.io.read_at(hash_place(block), &mut table)?;
        if rel == 1 {
            table.fill(0);
            self.io.write_at(hash_place(block), &table)?;
        } else {
            for (slot, entry) in table.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                if u32::from(u16::from_ne_bytes(*entry)) >= rel {
                    *entry = [0, 0];
                    self.io
                        .write_at(hash_place(block) + 2 * slot as u64, &[0, 0])?;
                }
            }
        }
        self.io.fence();
        let numbers: Vec<u8> = pages.iter().flat_map(|p| p.to_ne_bytes()).collect();
        self.io.write_at(page_place(block, rel), &numbers)?;
        self.io.fence();
        for (k, page) in pages.iter().enumerate() {
            let at = insert(&mut table, *page, rel + k as u32)?;
            self.io
                .write_at(hash_place(block) + at as u64, &table[at..at + 2])?;
        }
        Ok(())
    }

    /// Make a block that has the frames `pages` from its first place, and no
    /// other entry. The block is made in memory. Then one write changes the
    /// bytes from the first to the last one that is different. An entry of a
    /// frame that the block had already is at the same place, because each
    /// program adds the frames in their order and removes the newest first.
    /// So a reader of these frames finds them at each moment.
    fn fill_block(&mut self, block: u64, pages: &[u32]) -> Result<()> {
        self.grow_to(block + 1)?;
        let start = page_place(block, 1);
        let mut old = vec![0u8; ((block + 1) * BLOCK - start) as usize];
        self.io.read_at(start, &mut old)?;
        let mut new = old.clone();
        for (place, page) in new.as_chunks_mut::<4>().0.iter_mut().zip(pages) {
            *place = page.to_ne_bytes();
        }
        let table = &mut new[(hash_place(block) - start) as usize..];
        table.fill(0);
        for (rel, page) in (1..).zip(pages) {
            insert(table, *page, rel)?;
        }
        let differs = |at: &usize| old[*at] != new[*at];
        let first = (0..old.len()).find(differs);
        let last = (0..old.len()).rev().find(differs);
        if let (Some(first), Some(last)) = (first, last) {
            self.io.write_at(start + first as u64, &new[first..=last])?;
        }
        Ok(())
    }

    /// [`WalShm::build_for`] when no reader has a mark.
    #[cfg(test)]
    pub(super) fn build(&mut self, wal: &mut dyn Storage, page_size: u32) -> Result<ShmHeader> {
        self.build_for(wal, page_size, &[0, 1, 2, 3, 4])
    }

    /// Make the index from the WAL file, as the first program does after a
    /// crash: the caller has the write, checkpoint and recover locks, and the
    /// read marks `free` exclusive. All frames up to the last commit frame
    /// get an entry. The work depends on the number of frames, not on the
    /// size of the file. The number of copied frames starts again at 0,
    /// because the old value may not fit this WAL. Returns the new header,
    /// which is written.
    ///
    /// A reader that has one of the other marks can work at the same time:
    /// its mark stays, and [`WalShm::fill_block`] keeps its frames in place.
    pub(super) fn build_for(
        &mut self,
        wal: &mut dyn Storage,
        page_size: u32,
        free: &[usize],
    ) -> Result<ShmHeader> {
        let change = self.word(8)?.wrapping_add(1);
        self.invalidate()?;
        let mut pages = Vec::new();
        let mut committed = (0, 0, (0, 0));
        let head = walk(wal, page_size, |_, frame| {
            pages.push(frame.page);
            if frame.commit != 0 {
                committed = (pages.len(), frame.commit, frame.sum);
            }
        });
        let head = head?;
        pages.truncate(committed.0);

        self.set_backfill(0)?;
        self.set_backfill_attempted(0)?;
        for mark in free {
            self.set_read_mark(*mark, if *mark == 0 { 0 } else { MARK_FREE })?;
        }
        let (mut block, mut rest) = (0, &pages[..]);
        while !rest.is_empty() {
            let (part, tail) = rest.split_at(rest.len().min(capacity(block) as usize));
            self.fill_block(block, part)?;
            (block, rest) = (block + 1, tail);
        }
        self.io.fence();

        let mut header = ShmHeader {
            change,
            page_size,
            big_endian: false,
            last_frame: committed.0 as u32,
            db_pages: committed.1,
            frame_sum: committed.2,
            salts: [0; 8],
        };
        if let Some(head) = head {
            header.big_endian = head.big_endian;
            header.salts[..4].copy_from_slice(&head.salts.0.to_be_bytes());
            header.salts[4..].copy_from_slice(&head.salts.1.to_be_bytes());
            if committed.0 == 0 {
                header.frame_sum = head.sum;
            }
        }
        self.write_header(&header)?;
        Ok(header)
    }
}

/// Put frame `rel` of a block with the page `page` in the hash table of the
/// block: at the first empty place from the place of its hash. Returns the
/// offset of the entry in the table.
fn insert(table: &mut [u8], page: u32, rel: u32) -> Result<usize> {
    let mut slot = first_slot(page);
    for _ in 0..SLOTS {
        let at = 2 * slot as usize;
        if table[at..at + 2] == [0, 0] {
            // The place of a frame in its block is at most 4096.
            table[at..at + 2].copy_from_slice(&(rel as u16).to_ne_bytes());
            return Ok(at);
        }
        slot = (slot + 1) % SLOTS;
    }
    Err(Error::Corrupt("a WAL index hash table is full".into()))
}

/// The offset of a read mark.
fn mark_place(mark: usize) -> Result<u64> {
    if mark >= MARKS {
        return Err(Error::Corrupt("a WAL index has 5 read marks".into()));
    }
    Ok(MARKS_AT + 4 * mark as u64)
}
