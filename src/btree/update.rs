//! A new payload for a row that stays in its place in a table B-tree.

use super::cursor::MAX_DEPTH;
use super::delete::free_overflow;
use super::insert::{read, too_deep, write_overflow};
use super::page::{local_payload_size, LeafCell, TablePage};
use crate::error::{Error, Result};
use crate::storage::Pager;

/// Give the row `rowid` of the table with the root page `root` the record
/// `payload`. The leaf page is read once and written once. Returns `false`,
/// and changes nothing, when the row is not there or when the new cell does
/// not fit in its leaf page: the caller then removes the row and adds it
/// again, which can divide pages. The overflow pages of the old payload are
/// freed, and the new payload gets overflow pages as in a new row.
pub fn replace_payload(pager: &mut Pager, root: u32, rowid: i64, payload: &[u8]) -> Result<bool> {
    let mut number = root;
    for _ in 0..MAX_DEPTH {
        match read(pager, number)? {
            TablePage::Interior { cells, right_child } => {
                let at = cells.partition_point(|cell| cell.key < rowid);
                number = cells.get(at).map_or(right_child, |cell| cell.left_child);
            }
            TablePage::Leaf(mut cells) => {
                let Ok(at) = cells.binary_search_by_key(&rowid, |cell| cell.rowid) else {
                    return Ok(false);
                };
                let local = local_payload_size(pager.usable_size(), payload.len());
                let rest = &payload[local..];
                let cell = LeafCell {
                    rowid,
                    payload_size: payload.len(),
                    local: payload[..local].to_vec(),
                    // The number of the first overflow page is known after
                    // the pages are written. The size of the cell is the same
                    // for each number, so a stand-in tests the fit.
                    overflow: u32::from(!rest.is_empty()),
                };
                let old = std::mem::replace(&mut cells[at], cell);
                let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
                let mut page = TablePage::Leaf(cells);
                let Some(mut bytes) = page.encode(number, size, usable) else {
                    return Ok(false);
                };
                free_overflow(pager, &old)?;
                let overflow = write_overflow(pager, rest)?;
                if let (false, TablePage::Leaf(cells)) = (rest.is_empty(), &mut page) {
                    cells[at].overflow = overflow;
                    bytes = page
                        .encode(number, size, usable)
                        .ok_or(Error::Corrupt("a cell is too large".into()))?;
                }
                pager.write_page(number, bytes)?;
                return Ok(true);
            }
        }
    }
    Err(too_deep(root))
}
