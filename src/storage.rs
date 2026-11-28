//! Access to the database file: the file interface and the page reader.

mod file;
mod freelist;
mod journal;
mod pager;

pub use file::{FileStorage, MemStorage, Storage};
pub use pager::Pager;

#[cfg(test)]
mod tests_file;
#[cfg(test)]
mod tests_pager;
