//! The table B-tree: pages of rows in rowid order.

mod cursor;
mod delete;
mod insert;
mod page;
#[cfg(test)]
mod tests_delete;
#[cfg(test)]
mod tests_insert;

pub use cursor::{read_payload, TableCursor};
pub use delete::delete_row;
pub use insert::{insert_row, max_rowid};
pub use page::{local_payload_size, page_header_offset, InteriorCell, LeafCell, TablePage};
