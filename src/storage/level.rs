//! The lock levels of a database file and the lock bytes of a `-shm` file,
//! as in SQLite.

/// A lock level. A stronger level includes the weaker ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// No lock.
    None,
    /// A reader: no other program can write the database file.
    Shared,
    /// A writer that has not written the database file yet. Readers can
    /// still come.
    Reserved,
    /// The writer of the database file. No other program reads.
    Exclusive,
}

/// One lock byte of a `-shm` file. There are nine: the write lock (byte
/// 120), the checkpoint lock (121), the recover lock (122), five read marks
/// (123 to 127) and the DMS byte (128).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShmByte(usize);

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
    /// The number of lock bytes.
    #[cfg(any(unix, test))]
    pub const COUNT: usize = 9;

    /// The number of the byte, from 0.
    #[cfg(any(unix, test))]
    pub fn number(self) -> usize {
        self.0
    }

    /// The offset of the byte in the `-shm` file.
    #[cfg(unix)]
    pub fn offset(self) -> i64 {
        120 + self.0 as i64
    }
}
