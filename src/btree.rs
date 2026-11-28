//! The table B-tree: pages of rows in rowid order.

mod cursor;
mod page;

pub use cursor::{read_payload, TableCursor};
pub use page::{local_payload_size, page_header_offset, InteriorCell, LeafCell, TablePage};
