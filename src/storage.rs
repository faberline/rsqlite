//! Access to the database file: the file interface and the page reader.

mod file;
mod pager;

pub use file::{FileStorage, MemStorage, Storage};
pub use pager::Pager;
