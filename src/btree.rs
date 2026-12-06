//! The table B-tree: pages of rows in rowid order.

mod cursor;
mod delete;
mod index_cursor;
mod index_delete;
mod index_free;
mod index_insert;
mod index_page;
mod insert;
mod page;
mod table_free;
#[cfg(test)]
mod tests_delete;
#[cfg(test)]
mod tests_index;
#[cfg(test)]
mod tests_insert;
#[cfg(test)]
mod tests_reference;

pub use cursor::{read_payload, TableCursor};
pub use delete::delete_row;
pub use index_cursor::{compare_index_keys, IndexCursor};
pub use index_delete::delete_index_key;
pub use index_free::free_index_tree;
pub use index_insert::insert_index_key;
pub use index_page::{index_local_payload_size, IndexCell, IndexPage};
pub use insert::{insert_row, max_rowid};
pub use page::{local_payload_size, page_header_offset, InteriorCell, LeafCell, TablePage};
pub use table_free::free_table_tree;
