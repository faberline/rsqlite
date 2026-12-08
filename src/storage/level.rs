//! The lock levels of a database file, as in SQLite.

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
