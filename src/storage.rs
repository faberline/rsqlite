//! Access to the database file: the file interface and the page reader.

mod file;
mod freelist;
mod journal;
mod level;
#[cfg(unix)]
mod lock;
#[cfg(not(unix))]
#[path = "storage/lock_other.rs"]
mod lock;
mod pager;
mod real_path;
mod savepoint;
mod wal;
// The index of the WAL in the `-shm` file. Only tests use it until the pager
// does (issue 330), so the library has no unused code.
#[cfg(all(test, unix))]
mod wal_shm;

pub use file::{FileStorage, MemStorage, Storage};
pub use pager::Pager;
pub(crate) use savepoint::OnError;

#[cfg(test)]
mod tests_crash;
#[cfg(test)]
mod tests_faulty;
#[cfg(test)]
mod tests_file;
#[cfg(all(test, unix))]
mod tests_folder;
#[cfg(test)]
mod tests_journal_it;
#[cfg(all(test, unix))]
mod tests_link;
#[cfg(all(test, unix))]
mod tests_lock;
#[cfg(test)]
mod tests_open;
#[cfg(test)]
mod tests_pager;
#[cfg(test)]
mod tests_savepoint;
#[cfg(test)]
mod tests_wal;
#[cfg(all(test, unix))]
mod tests_wal_shm;
