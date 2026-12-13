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
mod tests_deep_index;
#[cfg(test)]
mod tests_delete;
#[cfg(test)]
mod tests_index;
#[cfg(test)]
mod tests_insert;
#[cfg(test)]
mod tests_property;
#[cfg(test)]
mod tests_reference;
#[cfg(test)]
mod tests_update;
mod update;

pub use cursor::TableCursor;
pub use delete::delete_row;
pub use index_cursor::{compare_index_keys, IndexCursor};
pub use index_delete::delete_index_key;
pub use index_free::free_index_tree;
pub use index_insert::insert_index_key;
#[cfg(test)]
pub use index_page::index_local_payload_size;
pub use index_page::IndexPage;
#[cfg(test)]
pub use insert::insert_row;
pub use insert::{insert_new_row, max_rowid, next_rowid};
#[cfg(test)]
pub use page::LeafCell;
pub use page::TablePage;
pub use table_free::free_table_tree;
pub use update::replace_payload;
