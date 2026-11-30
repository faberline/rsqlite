//! The removal of a row from a table B-tree.
//!
//! A leaf page that has no rows left becomes a free page, and its parent
//! loses the pointer to it. Pages are not merged: a page with few rows
//! stays. The tree is correct, and it can use more pages than it needs.

use super::cursor::MAX_DEPTH;
use super::insert::{read, store, too_deep};
use super::page::{LeafCell, TablePage};
use crate::error::{Error, Result};
use crate::storage::Pager;

/// The result of a removal below one page.
enum Outcome {
    /// The tree has no row with the rowid.
    Absent,
    /// The row is removed and the page has content.
    Kept,
    /// The row is removed, and the page is a free page now.
    Empty,
}

/// Put the overflow pages of a cell in the list of free pages.
pub(super) fn free_overflow(pager: &mut Pager, cell: &LeafCell) -> Result<()> {
    let rest = cell.payload_size - cell.local.len();
    let pages = rest.div_ceil(pager.usable_size() - 4);
    if pages > pager.page_count() as usize {
        let message = format!(
            "row {}: the payload is larger than the database",
            cell.rowid
        );
        return Err(Error::Corrupt(message));
    }
    let mut next = cell.overflow;
    for _ in 0..pages {
        let page = pager.read_page(next)?;
        pager.free_page(next)?;
        next = u32::from_be_bytes([page[0], page[1], page[2], page[3]]);
    }
    Ok(())
}

fn delete_at(
    pager: &mut Pager,
    (root, number): (u32, u32),
    rowid: i64,
    depth: usize,
) -> Result<Outcome> {
    if depth >= MAX_DEPTH {
        return Err(too_deep(root));
    }
    let page = match read(pager, number)? {
        TablePage::Leaf(mut cells) => {
            let Ok(at) = cells.binary_search_by_key(&rowid, |cell| cell.rowid) else {
                return Ok(Outcome::Absent);
            };
            free_overflow(pager, &cells.remove(at))?;
            TablePage::Leaf(cells)
        }
        TablePage::Interior {
            mut cells,
            mut right_child,
        } => {
            let at = cells.partition_point(|cell| cell.key < rowid);
            let child = cells.get(at).map_or(right_child, |cell| cell.left_child);
            match delete_at(pager, (root, child), rowid, depth + 1)? {
                Outcome::Empty => {}
                other => return Ok(other),
            }
            // The child is a free page now: remove the pointer to it.
            if at < cells.len() {
                cells.remove(at);
                TablePage::Interior { cells, right_child }
            } else if let Some(last) = cells.pop() {
                right_child = last.left_child;
                TablePage::Interior { cells, right_child }
            } else {
                // It was the only child.
                TablePage::Leaf(Vec::new())
            }
        }
    };
    let is_empty = matches!(&page, TablePage::Leaf(cells) if cells.is_empty());
    if is_empty && depth > 0 {
        pager.free_page(number)?;
        return Ok(Outcome::Empty);
    }
    // A root page stays, also when it has no rows.
    store(pager, number, page, depth == 0, false)?;
    Ok(Outcome::Kept)
}

/// Remove the row `rowid` from the table with the root page `root`. Returns
/// `false`, and changes nothing, when the table has no row with this rowid.
pub fn delete_row(pager: &mut Pager, root: u32, rowid: i64) -> Result<bool> {
    let outcome = delete_at(pager, (root, root), rowid, 0)?;
    Ok(!matches!(outcome, Outcome::Absent))
}
