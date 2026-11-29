//! Freeing the pages of an index B-tree, for `DROP INDEX`.

use super::index_delete::free_overflow;
use super::index_insert::read_index;
use super::index_page::IndexPage;
use crate::error::Result;
use crate::storage::Pager;

/// Put every page of the index B-tree with the root page `root` in the list
/// of free pages: each interior and leaf page, and the overflow pages of
/// each cell.
pub fn free_index_tree(pager: &mut Pager, root: u32) -> Result<()> {
    let mut pending = vec![root];
    while let Some(number) = pending.pop() {
        match read_index(pager, number)? {
            IndexPage::Leaf(cells) => {
                for cell in &cells {
                    if cell.overflow != 0 {
                        free_overflow(pager, cell)?;
                    }
                }
            }
            IndexPage::Interior { cells, right_child } => {
                pending.push(right_child);
                for cell in &cells {
                    pending.push(cell.left_child);
                    if cell.overflow != 0 {
                        free_overflow(pager, cell)?;
                    }
                }
            }
        }
        pager.free_page(number)?;
    }
    Ok(())
}
