//! Freeing the pages of a table B-tree, for `DROP TABLE`.

use super::delete::free_overflow;
use super::insert::read;
use super::page::TablePage;
use crate::error::{Error, Result};
use crate::storage::Pager;

/// Put every page of the table B-tree with the root page `root` in the list
/// of free pages: each interior and leaf page, and the overflow pages of
/// each cell. A tree with more pages than the file has is a loop, and it is
/// corrupt.
pub fn free_table_tree(pager: &mut Pager, root: u32) -> Result<()> {
    let mut pending = vec![root];
    let mut visited = 0u64;
    while let Some(number) = pending.pop() {
        count_visit(root, &mut visited, pager.page_count())?;
        match read(pager, number)? {
            TablePage::Leaf(cells) => {
                for cell in &cells {
                    if cell.overflow != 0 {
                        free_overflow(pager, cell)?;
                    }
                }
            }
            TablePage::Interior { cells, right_child } => {
                pending.push(right_child);
                for cell in &cells {
                    pending.push(cell.left_child);
                }
            }
        }
        pager.free_page(number)?;
    }
    Ok(())
}

/// Count one more visited page. A tree that visits more pages than the file
/// has has a loop.
pub(super) fn count_visit(root: u32, visited: &mut u64, pages: u32) -> Result<()> {
    *visited += 1;
    if *visited > u64::from(pages) {
        let message = format!("the table B-tree with the root page {root} has a loop");
        return Err(Error::Corrupt(message));
    }
    Ok(())
}
