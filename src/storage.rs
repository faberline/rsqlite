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
mod wal_shared;
mod wal_shm;

pub use file::{FileStorage, MemStorage, Storage};
pub use pager::Pager;
pub(crate) use savepoint::OnError;
pub use wal_shared::CheckpointMode;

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
mod tests_wal_shared;
#[cfg(all(test, unix))]
mod tests_wal_shm;
