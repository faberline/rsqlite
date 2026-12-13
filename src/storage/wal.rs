//! The write-ahead log (WAL): an index of the newest committed version of
//! each page.
//!
//! The file format is public. All numbers are big-endian `u32`. The header
//! is 32 bytes. Each frame has a 24-byte header and then one page.

use super::file::Storage;
use crate::error::Result;
use std::collections::HashMap;

/// The magic number of a WAL whose checksums are little-endian.
const MAGIC_LITTLE_ENDIAN: u32 = 0x377f_0682;
/// The magic number of a WAL whose checksums are big-endian. Its lowest bit
/// is 1.
const MAGIC_BIG_ENDIAN: u32 = 0x377f_0683;
/// The format version of the WAL.
const VERSION: u32 = 3_007_000;
pub(super) const HEADER_SIZE: u64 = 32;
pub(super) const FRAME_HEADER_SIZE: u64 = 24;

/// The newest committed frame of each page of a WAL file.
pub(super) struct WalIndex {
    /// Page number -> byte offset of the page content in the WAL file.
    frames: HashMap<u32, u64>,
    /// The database size in pages from the last commit frame. 0 when there is none.
    db_size: u32,
    /// Where a new commit goes. `None` when the WAL file has no valid header.
    tail: Option<Tail>,
}

/// The end of the valid part of a WAL file: what a new commit needs.
#[derive(Clone, Copy)]
struct Tail {
    /// The checksums are big-endian.
    big_endian: bool,
    /// The salts of the header. Each frame has them.
    salts: (u32, u32),
    /// The checksum of the last commit frame, or of the header when there is none.
    seed: (u32, u32),
    /// The offset where the next frame goes: the end of the last commit frame.
    end: u64,
}

impl WalIndex {
    /// An index with no frames.
    pub(super) fn empty() -> WalIndex {
        WalIndex {
            frames: HashMap::new(),
            db_size: 0,
            tail: None,
        }
    }

    /// Read the frames of the WAL. A frame that is not valid ends the scan,
    /// and so does a frame after the last commit frame. A wrong header gives
    /// an empty index. An error is a failed read of the storage.
    pub(super) fn scan(wal: &mut dyn Storage, page_size: u32) -> Result<WalIndex> {
        let frame_size = FRAME_HEADER_SIZE + u64::from(page_size);
        let mut index = WalIndex::empty();
        let mut pending = Vec::new();
        let head = walk(wal, page_size, |head, frame| {
            pending.push((frame.page, frame.offset + FRAME_HEADER_SIZE));
            if frame.commit != 0 {
                index.frames.extend(pending.drain(..));
                index.db_size = frame.commit;
                index.tail = Some(Tail {
                    big_endian: head.big_endian,
                    salts: head.salts,
                    seed: frame.sum,
                    end: frame.offset + frame_size,
                });
            }
        })?;
        if let (Some(head), None) = (head, index.tail) {
            index.tail = Some(Tail {
                big_endian: head.big_endian,
                salts: head.salts,
                seed: head.sum,
                end: HEADER_SIZE,
            });
        }
        Ok(index)
    }

    /// The offset of the content of `page` in the WAL file. `None` when the
    /// WAL has no committed frame for it.
    pub(super) fn page_offset(&self, page: u32) -> Option<u64> {
        self.frames.get(&page).copied()
    }

    /// The database size in pages from the last commit frame, 0 for an empty index.
    pub(super) fn db_size(&self) -> u32 {
        self.db_size
    }

    /// The number of committed frames of the WAL file.
    pub(super) fn frame_count(&self, page_size: u32) -> u32 {
        match self.tail {
            None => 0,
            Some(tail) => {
                let frame_size = FRAME_HEADER_SIZE + u64::from(page_size);
                ((tail.end - HEADER_SIZE) / frame_size) as u32
            }
        }
    }

    /// The pairs (page number, byte offset of the page content in the WAL
    /// file) of the newest committed frame of each page, sorted by page number.
    pub(super) fn pages(&self) -> Vec<(u32, u64)> {
        let mut pages: Vec<(u32, u64)> = self.frames.iter().map(|(p, o)| (*p, *o)).collect();
        pages.sort_by_key(|(page, _)| *page);
        pages
    }
}

/// What the header of a valid WAL file tells.
#[derive(Clone, Copy)]
pub(super) struct WalHead {
    /// The checksums are big-endian.
    pub(super) big_endian: bool,
    /// The salts of the header. Each frame has them.
    pub(super) salts: (u32, u32),
    /// The checksum of the header.
    pub(super) sum: (u32, u32),
}

/// One valid frame of a WAL file.
pub(super) struct WalFrame {
    /// The page number.
    pub(super) page: u32,
    /// The database size in pages when the frame commits, else 0.
    pub(super) commit: u32,
    /// The offset of the frame header in the WAL file.
    pub(super) offset: u64,
    /// The checksum of the frame, which is also the seed of the next frame.
    pub(super) sum: (u32, u32),
}

/// Check the header of a WAL file, then give each valid frame to `on_frame`
/// in order. A frame that is not valid ends the walk. `None` means that the
/// WAL has no valid header for `page_size`. An error is a failed read of the
/// storage.
pub(super) fn walk(
    wal: &mut dyn Storage,
    page_size: u32,
    mut on_frame: impl FnMut(&WalHead, &WalFrame),
) -> Result<Option<WalHead>> {
    let size = wal.size()?;
    if size < HEADER_SIZE {
        return Ok(None);
    }
    let mut header = [0u8; HEADER_SIZE as usize];
    wal.read_at(0, &mut header)?;
    let magic = be32(&header, 0);
    if magic != MAGIC_LITTLE_ENDIAN && magic != MAGIC_BIG_ENDIAN {
        return Ok(None);
    }
    let big_endian = magic == MAGIC_BIG_ENDIAN;
    if be32(&header, 4) != VERSION || be32(&header, 8) != page_size {
        return Ok(None);
    }
    let header_sum = (be32(&header, 24), be32(&header, 28));
    if checksum(big_endian, &header[..24], (0, 0)) != header_sum {
        return Ok(None);
    }
    let salts = (be32(&header, 16), be32(&header, 20));
    let head = WalHead {
        big_endian,
        salts,
        sum: header_sum,
    };

    let frame_size = FRAME_HEADER_SIZE + u64::from(page_size);
    let count = (size - HEADER_SIZE) / frame_size;
    let mut seed = header_sum;
    let mut bytes = vec![0u8; frame_size as usize];
    for k in 0..count {
        let offset = HEADER_SIZE + k * frame_size;
        wal.read_at(offset, &mut bytes)?;
        let page = be32(&bytes, 0);
        let commit = be32(&bytes, 4);
        if page == 0 || (be32(&bytes, 8), be32(&bytes, 12)) != salts {
            break;
        }
        // The checksum chains from the frame before: the first 8 bytes
        // of the frame header, then the page.
        let sum = checksum(
            big_endian,
            &bytes[24..],
            checksum(big_endian, &bytes[..8], seed),
        );
        if sum != (be32(&bytes, 16), be32(&bytes, 20)) {
            break;
        }
        seed = sum;
        let frame = WalFrame {
            page,
            commit,
            offset,
            sum,
        };
        on_frame(&head, &frame);
    }
    Ok(Some(head))
}

/// Copy the newest committed version of each page from the WAL to the
/// database file, then reset the WAL to 0 bytes. The database file gets the
/// size of the last commit and is synced before the WAL is reset. Returns the
/// frame count of the WAL before the reset. An index with no commit writes
/// nothing and returns 0.
pub(super) fn checkpoint(
    wal: &mut dyn Storage,
    database: &mut dyn Storage,
    index: &WalIndex,
    page_size: u32,
) -> Result<u32> {
    if index.db_size() == 0 {
        wal.set_size(0)?;
        wal.sync()?;
        return Ok(0);
    }
    let frames = index.frame_count(page_size);
    let mut content = vec![0u8; page_size as usize];
    for (page, offset) in index.pages() {
        wal.read_at(offset, &mut content)?;
        database.write_at(u64::from(page - 1) * u64::from(page_size), &content)?;
    }
    database.set_size(u64::from(index.db_size()) * u64::from(page_size))?;
    database.sync()?;
    wal.set_size(0)?;
    wal.sync()?;
    Ok(frames)
}

/// The 32 bytes of a new WAL header with the salts `salts`, and their
/// checksum: the seed of the first frame.
pub(super) fn new_header(page_size: u32, salts: (u32, u32)) -> (Vec<u8>, (u32, u32)) {
    let mut header = Vec::with_capacity(HEADER_SIZE as usize);
    for word in [MAGIC_LITTLE_ENDIAN, VERSION, page_size, 0, salts.0, salts.1] {
        header.extend(word.to_be_bytes());
    }
    let sum = checksum(false, &header, (0, 0));
    header.extend(sum.0.to_be_bytes());
    header.extend(sum.1.to_be_bytes());
    (header, sum)
}

/// Add the frames of one commit to `bytes`: a frame for each page of
/// `pages`, the last one with `db_pages` as the database size. The WAL has
/// the header `head`, and `head.sum` is the checksum of the frame before.
/// Returns the checksum of the last frame.
pub(super) fn add_frames(
    bytes: &mut Vec<u8>,
    head: &WalHead,
    pages: &[(u32, Vec<u8>)],
    db_pages: u32,
) -> (u32, u32) {
    let mut seed = head.sum;
    for (k, (number, content)) in pages.iter().enumerate() {
        let commit = if k + 1 == pages.len() { db_pages } else { 0 };
        let start = bytes.len();
        for word in [*number, commit, head.salts.0, head.salts.1] {
            bytes.extend(word.to_be_bytes());
        }
        seed = checksum(
            head.big_endian,
            content,
            checksum(head.big_endian, &bytes[start..start + 8], seed),
        );
        bytes.extend(seed.0.to_be_bytes());
        bytes.extend(seed.1.to_be_bytes());
        bytes.extend(content);
    }
    seed
}

/// Append one commit to a WAL file: a frame for each page of `pages`, the
/// last one with `db_pages` as the database size. `pages` is in the order to
/// write, and each page has `page_size` bytes. When the WAL has no valid
/// header, a new header is written with the salts from `nonce`. The frames
/// after the last commit frame of `index` are overwritten. The file is cut
/// after the new frames, and it is synced. Only for a WAL that no other
/// program uses: see `wal_shared.rs` for the other way.
pub(super) fn append_commit(
    wal: &mut dyn Storage,
    index: &WalIndex,
    page_size: u32,
    pages: &[(u32, Vec<u8>)],
    db_pages: u32,
    nonce: u32,
) -> Result<()> {
    let (start, head, mut bytes) = match index.tail {
        Some(tail) => {
            let head = WalHead {
                big_endian: tail.big_endian,
                salts: tail.salts,
                sum: tail.seed,
            };
            (tail.end, head, Vec::new())
        }
        None => {
            let salts = (nonce, nonce.rotate_left(16) ^ 0x9e37_79b9);
            let (header, sum) = new_header(page_size, salts);
            let head = WalHead {
                big_endian: false,
                salts,
                sum,
            };
            (0, head, header)
        }
    };
    add_frames(&mut bytes, &head, pages, db_pages);
    wal.write_at(start, &bytes)?;
    wal.set_size(start + bytes.len() as u64)?;
    wal.sync()
}

/// The checksum of `bytes` from `seed`. `bytes` has a length that is a
/// multiple of 8. The words are big-endian when `big_endian` is true.
pub(super) fn checksum(big_endian: bool, bytes: &[u8], seed: (u32, u32)) -> (u32, u32) {
    let (mut s0, mut s1) = seed;
    for chunk in bytes.as_chunks::<8>().0 {
        let (x0, x1) = if big_endian {
            (be32(chunk, 0), be32(chunk, 4))
        } else {
            (le32(chunk, 0), le32(chunk, 4))
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

pub(super) fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
