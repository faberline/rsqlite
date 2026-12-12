//! Storage for the crash tests. A pair of files (the database and its
//! journal) that stops at a chosen step and keeps what a loss of power can
//! leave: all the writes, only the writes up to the last sync, the writes up
//! to the last sync and some of the later ones, or all the writes of the
//! database and only the synced part of the journal (a journal that was not
//! made safe is gone).
//!
//! A sync of a storage makes its bytes and its name safe (see
//! `Storage::sync`). The order of the sync of a folder of real files is
//! checked in `tests_folder.rs`.

use super::file::{MemStorage, Storage};
use crate::error::{Error, Result};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The two files after a stop: the database and the journal.
pub(super) type Image = (Vec<u8>, Vec<u8>);

/// What a file did in one step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Write,
    Resize,
    Sync,
}

/// A change of a file that a sync did not make safe yet.
#[derive(Clone, Debug)]
enum Op {
    Write(u64, Vec<u8>),
    Resize(u64),
}

impl Op {
    fn apply(&self, bytes: &mut Vec<u8>) {
        match self {
            Op::Write(offset, data) => {
                let end = *offset as usize + data.len();
                if bytes.len() < end {
                    bytes.resize(end, 0);
                }
                bytes[*offset as usize..end].copy_from_slice(data);
            }
            Op::Resize(size) => bytes.resize(*size as usize, 0),
        }
    }
}

/// The steps of both files and the step that failed. A step is a write, a
/// change of the size or a sync.
struct World {
    left: Cell<u32>,
    trace: RefCell<Vec<(usize, Kind)>>,
    attempt: RefCell<Option<(usize, Op)>>,
}

/// One file: its bytes now, its bytes at the last sync and the changes
/// since then.
struct Disk {
    now: MemStorage,
    durable: Vec<u8>,
    pending: Vec<Op>,
}

/// A database and a journal that stop when `budget` steps are used up.
pub(super) struct Crash {
    world: Rc<World>,
    disks: [Rc<RefCell<Disk>>; 2],
}

struct Faulty {
    world: Rc<World>,
    disk: Rc<RefCell<Disk>>,
    file: usize,
}

impl Crash {
    pub(super) fn new(db: &[u8], journal: &[u8], budget: u32) -> Crash {
        let disk = |bytes: &[u8]| {
            Rc::new(RefCell::new(Disk {
                now: MemStorage::new(bytes.to_vec()),
                durable: bytes.to_vec(),
                pending: Vec::new(),
            }))
        };
        Crash {
            world: Rc::new(World {
                left: Cell::new(budget),
                trace: RefCell::new(Vec::new()),
                attempt: RefCell::new(None),
            }),
            disks: [disk(db), disk(journal)],
        }
    }

    /// The database and the journal, for `Pager::with_journal`.
    pub(super) fn storages(&self) -> (Box<dyn Storage>, Box<dyn Storage>) {
        let file = |file: usize| -> Box<dyn Storage> {
            Box::new(Faulty {
                world: self.world.clone(),
                disk: self.disks[file].clone(),
                file,
            })
        };
        (file(0), file(1))
    }

    /// The steps so far: the file (0 database, 1 journal) and the kind.
    pub(super) fn trace(&self) -> Vec<(usize, Kind)> {
        self.world.trace.borrow().clone()
    }

    /// All writes up to the stop.
    pub(super) fn all(&self) -> Image {
        let now = |file: usize| self.disks[file].borrow().now.bytes();
        (now(0), now(1))
    }

    /// The writes up to the last sync of each file.
    pub(super) fn durable(&self) -> Image {
        let durable = |file: usize| self.disks[file].borrow().durable.clone();
        (durable(0), durable(1))
    }

    /// All writes of the database, and of the journal only what a sync made
    /// safe. A journal whose file or whose name was not made safe is gone
    /// (or short), and the database has every write.
    pub(super) fn unnamed(&self) -> Image {
        (self.all().0, self.durable().1)
    }

    /// The writes up to the last sync, and some of the later changes, also
    /// the step that failed. Each one stays with a chance of 1 in 2, and the
    /// last one that stays can be cut in the middle of a page.
    pub(super) fn torn(&self, rng: &mut Rng) -> Image {
        let mut image = |file: usize| {
            let disk = self.disks[file].borrow();
            let mut ops = disk.pending.clone();
            ops.extend(
                self.world
                    .attempt
                    .borrow()
                    .iter()
                    .filter(|(at, _)| *at == file)
                    .map(|(_, op)| op.clone()),
            );
            ops.retain(|_| rng.chance(50));
            if let Some(Op::Write(_, data)) = ops.last_mut() {
                if data.len() > 1 && rng.chance(50) {
                    data.truncate(1 + rng.below(data.len() - 1));
                }
            }
            let mut bytes = disk.durable.clone();
            for op in &ops {
                op.apply(&mut bytes);
            }
            bytes
        };
        (image(0), image(1))
    }
}

impl Faulty {
    /// Use one step of the budget, or fail: then `op` is the change that
    /// did not happen.
    fn step(&self, kind: Kind, op: Option<Op>) -> Result<()> {
        let left = self.world.left.get();
        if left == 0 {
            *self.world.attempt.borrow_mut() = op.map(|op| (self.file, op));
            return Err(Error::Io("the test stopped the storage".into()));
        }
        self.world.left.set(left - 1);
        self.world.trace.borrow_mut().push((self.file, kind));
        if let Some(op) = op {
            self.disk.borrow_mut().pending.push(op);
        }
        Ok(())
    }
}

impl Storage for Faulty {
    fn size(&mut self) -> Result<u64> {
        self.disk.borrow_mut().now.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.disk.borrow_mut().now.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        self.step(Kind::Write, Some(Op::Write(offset, bytes.to_vec())))?;
        self.disk.borrow_mut().now.write_at(offset, bytes)
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        self.step(Kind::Resize, Some(Op::Resize(size)))?;
        self.disk.borrow_mut().now.set_size(size)
    }

    fn sync(&mut self) -> Result<()> {
        self.step(Kind::Sync, None)?;
        let mut disk = self.disk.borrow_mut();
        disk.durable = disk.now.bytes();
        disk.pending.clear();
        Ok(())
    }
}

/// The most bytes that a [`Limited`] storage takes.
const LIMIT: u64 = 1 << 26;

/// Bytes in memory that refuse a size above 64 MiB. A damaged journal with
/// a wild page number must give an error in a test, not use all memory.
pub(super) struct Limited(pub(super) MemStorage);

impl Storage for Limited {
    fn size(&mut self) -> Result<u64> {
        self.0.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.0.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        match offset.saturating_add(bytes.len() as u64) <= LIMIT {
            true => self.0.write_at(offset, bytes),
            false => Err(Error::Io(
                "the test refuses a write far past the end".into(),
            )),
        }
    }

    fn set_size(&mut self, size: u64) -> Result<()> {
        match size <= LIMIT {
            true => self.0.set_size(size),
            false => Err(Error::Io("the test refuses a very large file".into())),
        }
    }

    fn sync(&mut self) -> Result<()> {
        self.0.sync()
    }
}

/// A generator of numbers (xorshift64): a seed gives the same numbers on
/// each machine.
pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn from_seed(seed: u64) -> Rng {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for _ in 0..4 {
            rng.next();
        }
        rng
    }

    pub(super) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number in `0..n`. `n` must not be 0.
    pub(super) fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// `true` in `percent` of 100 calls.
    pub(super) fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

#[test]
fn a_limited_storage_refuses_a_write_far_past_the_end() {
    let memory = MemStorage::new(vec![1, 2, 3]);
    let mut storage = Limited(memory.clone());
    storage.write_at(1, &[9]).unwrap();
    storage.sync().unwrap();
    assert_eq!(storage.size().unwrap(), 3);
    let mut byte = [0u8];
    storage.read_at(1, &mut byte).unwrap();
    assert_eq!(byte, [9]);
    assert!(storage.write_at(LIMIT, &[1]).is_err());
    assert!(storage.write_at(u64::MAX, &[1]).is_err());
    assert!(storage.set_size(LIMIT + 1).is_err());
    storage.set_size(LIMIT).unwrap();
    assert_eq!(memory.bytes().len() as u64, LIMIT);
}

#[test]
fn a_crash_keeps_what_a_loss_of_power_can_keep() {
    let crash = Crash::new(&[0; 8], &[], 5);
    let (mut db, mut journal) = crash.storages();
    db.write_at(0, &[1, 1]).unwrap();
    journal.write_at(0, &[7; 6]).unwrap();
    journal.sync().unwrap();
    db.write_at(2, &[2, 2, 2]).unwrap();
    db.set_size(6).unwrap();
    // The budget is used up: this write does not happen.
    assert!(db.write_at(4, &[3]).is_err());
    assert_eq!(
        crash.trace(),
        [
            (0, Kind::Write),
            (1, Kind::Write),
            (1, Kind::Sync),
            (0, Kind::Write),
            (0, Kind::Resize)
        ]
    );
    assert_eq!(crash.all(), (vec![1, 1, 2, 2, 2, 0], vec![7; 6]));
    assert_eq!(crash.durable(), (vec![0; 8], vec![7; 6]));
    // A torn image has the durable bytes, and some of the later changes.
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..40 {
        let (db_bytes, journal_bytes) = crash.torn(&mut Rng::from_seed(seed));
        assert_eq!(journal_bytes, vec![7; 6]);
        assert!(db_bytes.len() == 8 || db_bytes.len() == 6);
        seen.insert(db_bytes);
    }
    assert!(seen.contains(&vec![0; 8]));
    assert!(seen.len() > 4, "{seen:?}");
}

#[test]
fn a_journal_that_was_not_synced_is_gone_in_the_unnamed_image() {
    let crash = Crash::new(&[0; 4], &[], 9);
    let (mut db, mut journal) = crash.storages();
    journal.write_at(0, &[7; 3]).unwrap();
    db.write_at(0, &[1, 1]).unwrap();
    // The journal has no sync yet: it is gone, and the database has its write.
    assert_eq!(crash.unnamed(), (vec![1, 1, 0, 0], vec![]));
    journal.sync().unwrap();
    journal.write_at(3, &[8]).unwrap();
    // Only the synced part of the journal stays.
    assert_eq!(crash.unnamed(), (vec![1, 1, 0, 0], vec![7; 3]));
    assert_eq!(crash.all().1, vec![7, 7, 7, 8]);
}
