//! The removal of a row from a table B-tree.
//!
//! A page that has no rows left becomes a free page, and its parent loses the
//! pointer to it. A page that has few rows is merged with a neighbour when
//! the rows of the two fit in one page. A root with one child left takes the
//! content of that child.

use super::cursor::MAX_DEPTH;
use super::insert::{read, store, too_deep};
use super::page::{InteriorCell, LeafCell, TablePage};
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

/// True when the page uses less than a third of its bytes.
fn is_small(page: &TablePage, usable: usize) -> bool {
    page.encoded_size() < usable / 3
}

/// The content of two neighbour pages in one page. `separator` is the key
/// of the parent between them (it is used for two interior pages).
fn join(left: TablePage, right: TablePage, separator: i64) -> Option<TablePage> {
    match (left, right) {
        (TablePage::Leaf(mut cells), TablePage::Leaf(more)) => {
            cells.extend(more);
            Some(TablePage::Leaf(cells))
        }
        (
            TablePage::Interior {
                cells: mut all,
                right_child: middle,
            },
            TablePage::Interior {
                cells: more,
                right_child,
            },
        ) => {
            all.push(InteriorCell {
                left_child: middle,
                key: separator,
            });
            all.extend(more);
            Some(TablePage::Interior {
                cells: all,
                right_child,
            })
        }
        _ => None,
    }
}

/// The child `at` of an interior page (`at == cells.len()` is `right_child`)
/// lost a row and is small. Merge it with a neighbour: the pair of the child
/// and its right neighbour first, then the pair of its left neighbour and the
/// child. Returns `true` when a pair is merged: the merged content is in the
/// left page of the pair, the right page of the pair is a free page, and the
/// parent has no pointer to it. Returns `false`, and changes nothing, when
/// neither pair fits in one page.
fn merge_children(
    pager: &mut Pager,
    cells: &mut Vec<InteriorCell>,
    right_child: &mut u32,
    at: usize,
) -> Result<bool> {
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    // The pairs that can be merged: `j` and `j + 1`. The child is the left
    // page of the pair `at` and the right page of the pair `at - 1`.
    let mut pairs = Vec::new();
    if at < cells.len() {
        pairs.push(at);
    }
    if at > 0 {
        pairs.push(at - 1);
    }
    for j in pairs {
        let left = cells[j].left_child;
        let right = cells
            .get(j + 1)
            .map_or(*right_child, |cell| cell.left_child);
        let (a, b) = (read(pager, left)?, read(pager, right)?);
        let Some(merged) = join(a, b, cells[j].key) else {
            let message = format!("the pages {left} and {right} are not of one kind");
            return Err(Error::Corrupt(message));
        };
        let Some(bytes) = merged.encode(left, size, usable) else {
            continue;
        };
        pager.write_page(left, bytes)?;
        pager.free_page(right)?;
        if j + 1 < cells.len() {
            // The merged page is below the key of the next cell.
            cells[j + 1].left_child = left;
            cells.remove(j);
        } else {
            cells.remove(j);
            *right_child = left;
        }
        return Ok(true);
    }
    Ok(false)
}

/// The root page `number` has two children. When their content fits in the
/// root page, write it there, free the two children and return `true`.
/// Otherwise return `false` and change nothing.
fn merge_into_root(
    pager: &mut Pager,
    number: u32,
    cells: &[InteriorCell],
    right_child: u32,
) -> Result<bool> {
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    let (left, right) = (cells[0].left_child, right_child);
    let (a, b) = (read(pager, left)?, read(pager, right)?);
    let Some(merged) = join(a, b, cells[0].key) else {
        let message = format!("the pages {left} and {right} are not of one kind");
        return Err(Error::Corrupt(message));
    };
    let Some(bytes) = merged.encode(number, size, usable) else {
        return Ok(false);
    };
    pager.write_page(number, bytes)?;
    pager.free_page(left)?;
    pager.free_page(right)?;
    Ok(true)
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
            let usable = pager.usable_size();
            let mut only_child_removed = false;
            match delete_at(pager, (root, child), rowid, depth + 1)? {
                Outcome::Absent => return Ok(Outcome::Absent),
                Outcome::Empty => {
                    // The child is a free page now: remove the pointer to it.
                    if at < cells.len() {
                        cells.remove(at);
                    } else if let Some(last) = cells.pop() {
                        right_child = last.left_child;
                    } else {
                        only_child_removed = true;
                    }
                }
                Outcome::Kept => {
                    let small = is_small(&read(pager, child)?, usable);
                    if small && depth == 0 && cells.len() == 1 {
                        // Two children: the root takes their content when it fits.
                        merge_into_root(pager, number, &cells, right_child)?;
                        return Ok(Outcome::Kept);
                    }
                    // A page that is not the root keeps one cell at least.
                    let merge = small
                        && cells.len() >= 2
                        && merge_children(pager, &mut cells, &mut right_child, at)?;
                    if !merge {
                        return Ok(Outcome::Kept);
                    }
                }
            }
            if only_child_removed {
                // It was the only child.
                TablePage::Leaf(Vec::new())
            } else {
                TablePage::Interior { cells, right_child }
            }
        }
    };
    let is_empty = matches!(&page, TablePage::Leaf(cells) if cells.is_empty());
    if is_empty && depth > 0 {
        pager.free_page(number)?;
        return Ok(Outcome::Empty);
    }
    // A root with one child left: the root takes the content of the child,
    // so that the root page number stays and the tree has one level less.
    if let (0, TablePage::Interior { cells, right_child }) = (depth, &page) {
        if cells.is_empty() {
            let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
            let child = *right_child;
            let content = read(pager, child)?;
            if let Some(bytes) = content.encode(number, size, usable) {
                pager.write_page(number, bytes)?;
                pager.free_page(child)?;
                return Ok(Outcome::Kept);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::{join, InteriorCell, LeafCell, TablePage};

    fn cell(rowid: i64) -> LeafCell {
        LeafCell {
            rowid,
            payload_size: 1,
            local: vec![1],
            overflow: 0,
        }
    }

    fn pair(left_child: u32, key: i64) -> InteriorCell {
        InteriorCell { left_child, key }
    }

    #[test]
    fn two_pages_join_or_not() {
        let leaf = |rowids: &[i64]| TablePage::Leaf(rowids.iter().map(|r| cell(*r)).collect());
        assert!(join(
            leaf(&[]),
            TablePage::Interior {
                cells: vec![],
                right_child: 3
            },
            0
        )
        .is_none());
        assert_eq!(join(leaf(&[1]), leaf(&[2]), 0), Some(leaf(&[1, 2])));
        let left = TablePage::Interior {
            cells: vec![pair(5, 1)],
            right_child: 6,
        };
        let right = TablePage::Interior {
            cells: vec![pair(7, 9)],
            right_child: 8,
        };
        let want = TablePage::Interior {
            cells: vec![pair(5, 1), pair(6, 4), pair(7, 9)],
            right_child: 8,
        };
        assert_eq!(join(left, right, 4), Some(want));
    }
}
