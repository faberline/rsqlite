//! The removal of an entry from an index B-tree.
//!
//! An index B-tree is not a B+ tree: an interior cell is an entry of the
//! index, and it is not repeated in a leaf. So a key in an interior page is
//! replaced by the last entry of its left subtree. A page that has no cell
//! left (other than the root) is merged with a sibling. Pages are not merged
//! when they are only small: the tree is correct, and it can use more pages
//! than it needs.

use std::cmp::Ordering;

use super::cursor::MAX_DEPTH;
use super::index_insert::{compare_entries, divide, entry_values, read_index, store, Split};
use super::index_page::{IndexCell, IndexPage};
use super::insert::too_deep;
use crate::error::{Error, Result};
use crate::storage::Pager;
use crate::value::Value;

/// The result of a removal below one page.
enum Outcome {
    /// The tree has no entry equal to the key, and nothing changed.
    Absent,
    /// The entry is removed and the page has content.
    Kept,
    /// The entry is removed, and the page has no cell left. The page is
    /// written, and its parent frees it in `merge`.
    Empty,
    /// The page was divided: the parent takes the middle cell.
    Split(Split),
}

/// Put the overflow pages of a cell in the list of free pages.
fn free_overflow(pager: &mut Pager, cell: &IndexCell) -> Result<()> {
    let rest = cell.payload_size - cell.local.len();
    let pages = rest.div_ceil(pager.usable_size() - 4);
    let mut next = cell.overflow;
    for _ in 0..pages {
        let page = pager.read_page(next)?;
        pager.free_page(next)?;
        next = u32::from_be_bytes([page[0], page[1], page[2], page[3]]);
    }
    Ok(())
}

/// The position of `key` among `cells`, and whether a cell is equal to it.
/// The position is the cell of the entry, or the child to enter when no cell
/// is equal.
fn locate(pager: &mut Pager, cells: &[IndexCell], key: &[Value]) -> Result<(usize, bool)> {
    for (index, cell) in cells.iter().enumerate() {
        match compare_entries(&entry_values(pager, cell)?, key) {
            Ordering::Less => {}
            Ordering::Equal => return Ok((index, true)),
            Ordering::Greater => return Ok((index, false)),
        }
    }
    Ok((cells.len(), false))
}

/// Write `page` as page `number`, and give the outcome of the page. A page
/// that is not the root and has no cell is `Empty`.
fn finish(pager: &mut Pager, number: u32, page: IndexPage, is_root: bool) -> Result<Outcome> {
    let empty = match &page {
        IndexPage::Leaf(cells) => cells.is_empty(),
        IndexPage::Interior { cells, .. } => cells.is_empty(),
    };
    Ok(match store(pager, number, page, is_root)? {
        Some(split) => Outcome::Split(split),
        None if empty && !is_root => Outcome::Empty,
        None => Outcome::Kept,
    })
}

/// Merge the empty child at position `at` of an interior page with a sibling.
/// The child at `at` is the pointer of `cells[at]`, or `right_child` when
/// `at` is the number of cells. The separator between the two children is
/// the cell before the empty pointer, or the cell at `at` when the empty child
/// is the first one.
fn merge(
    pager: &mut Pager,
    cells: &mut Vec<IndexCell>,
    right_child: &mut u32,
    at: usize,
) -> Result<()> {
    let (sep_at, empty_is_left) = if at < cells.len() {
        (at, true)
    } else {
        let sep_at = at.checked_sub(1).ok_or(Error::Corrupt(
            "an interior index page has no entries".into(),
        ))?;
        (sep_at, false)
    };
    let left_no = cells[sep_at].left_child;
    let right_no = cells
        .get(sep_at + 1)
        .map_or(*right_child, |cell| cell.left_child);
    let left = read_index(pager, left_no)?;
    let right = read_index(pager, right_no)?;
    let sep = cells[sep_at].clone();
    let merged = match (left, right) {
        (IndexPage::Leaf(mut left), IndexPage::Leaf(right)) => {
            left.push(IndexCell {
                left_child: 0,
                ..sep
            });
            left.extend(right);
            IndexPage::Leaf(left)
        }
        (
            IndexPage::Interior {
                cells: mut left,
                right_child: left_right,
            },
            IndexPage::Interior {
                cells: right,
                right_child: right_right,
            },
        ) => {
            left.push(IndexCell {
                left_child: left_right,
                ..sep
            });
            left.extend(right);
            IndexPage::Interior {
                cells: left,
                right_child: right_right,
            }
        }
        _ => {
            return Err(Error::Corrupt(
                "the pages of one level are not of the same kind".into(),
            ))
        }
    };
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    let (keep, free) = if empty_is_left {
        (right_no, left_no)
    } else {
        (left_no, right_no)
    };
    if let Some(bytes) = merged.encode(keep, size, usable) {
        // The merged page is written to the page that stays. The pointer
        // after the removed cell must point to it: the pointer of the right
        // sibling is redirected to the left page when the left page stays.
        if !empty_is_left {
            let pointer = match cells.get_mut(sep_at + 1) {
                Some(cell) => &mut cell.left_child,
                None => &mut *right_child,
            };
            *pointer = keep;
        }
        pager.write_page(keep, bytes)?;
        pager.free_page(free)?;
        cells.remove(sep_at);
        return Ok(());
    }
    // It does not fit in one page: divide it again, as an insert does.
    let fit = |part: &IndexPage, at: u32| {
        part.encode(at, size, usable)
            .ok_or(Error::Corrupt("a part is too large".into()))
    };
    let (left_part, middle, right_part) = divide(merged)?;
    pager.write_page(left_no, fit(&left_part, left_no)?)?;
    pager.write_page(right_no, fit(&right_part, right_no)?)?;
    cells[sep_at] = IndexCell {
        left_child: left_no,
        ..middle
    };
    Ok(())
}

/// Apply the outcome `child` of the child at position `at` of the interior
/// page `number`, and write the page. `changed` is true when the caller has
/// already replaced a cell of this page.
fn after_child(
    pager: &mut Pager,
    (number, is_root): (u32, bool),
    (mut cells, mut right_child): (Vec<IndexCell>, u32),
    at: usize,
    child: Outcome,
    changed: bool,
) -> Result<Outcome> {
    match child {
        Outcome::Absent => return Ok(Outcome::Absent),
        Outcome::Kept if !changed => return Ok(Outcome::Kept),
        Outcome::Kept => {}
        Outcome::Split(split) => {
            // The old child is now the left of `split.middle`, and the
            // pointer after it goes to the new right part.
            cells.insert(at, split.middle);
            match cells.get_mut(at + 1) {
                Some(cell) => cell.left_child = split.right,
                None => right_child = split.right,
            }
        }
        Outcome::Empty => merge(pager, &mut cells, &mut right_child, at)?,
    }
    finish(
        pager,
        number,
        IndexPage::Interior { cells, right_child },
        is_root,
    )
}

/// Remove the last entry below page `number`, and give it. Its overflow pages
/// are not freed: the caller keeps the cell.
fn remove_last(
    pager: &mut Pager,
    (root, number): (u32, u32),
    depth: usize,
) -> Result<(IndexCell, Outcome)> {
    if depth >= MAX_DEPTH {
        return Err(too_deep(root));
    }
    let is_root = depth == 0;
    match read_index(pager, number)? {
        IndexPage::Leaf(mut cells) => {
            let cell = cells
                .pop()
                .ok_or(Error::Corrupt("an index page has no entries".into()))?;
            let outcome = finish(pager, number, IndexPage::Leaf(cells), is_root)?;
            Ok((cell, outcome))
        }
        IndexPage::Interior { cells, right_child } => {
            let at = cells.len();
            let (cell, below) = remove_last(pager, (root, right_child), depth + 1)?;
            let outcome = after_child(
                pager,
                (number, is_root),
                (cells, right_child),
                at,
                below,
                false,
            )?;
            Ok((cell, outcome))
        }
    }
}

/// Remove the entry equal to `key` below page `number`.
fn remove_key(
    pager: &mut Pager,
    (root, number): (u32, u32),
    key: &[Value],
    depth: usize,
) -> Result<Outcome> {
    if depth >= MAX_DEPTH {
        return Err(too_deep(root));
    }
    let is_root = depth == 0;
    match read_index(pager, number)? {
        IndexPage::Leaf(mut cells) => {
            let (at, found) = locate(pager, &cells, key)?;
            if !found {
                return Ok(Outcome::Absent);
            }
            free_overflow(pager, &cells.remove(at))?;
            finish(pager, number, IndexPage::Leaf(cells), is_root)
        }
        IndexPage::Interior {
            mut cells,
            right_child,
        } => {
            let (at, found) = locate(pager, &cells, key)?;
            if !found {
                let child = cells.get(at).map_or(right_child, |cell| cell.left_child);
                let below = remove_key(pager, (root, child), key, depth + 1)?;
                return after_child(
                    pager,
                    (number, is_root),
                    (cells, right_child),
                    at,
                    below,
                    false,
                );
            }
            // The entry is in this page: it is replaced by the last entry of
            // its left subtree, which keeps the left child of the old cell.
            let old = cells[at].clone();
            let (mut last, below) = remove_last(pager, (root, old.left_child), depth + 1)?;
            free_overflow(pager, &old)?;
            last.left_child = old.left_child;
            cells[at] = last;
            after_child(
                pager,
                (number, is_root),
                (cells, right_child),
                at,
                below,
                true,
            )
        }
    }
}

/// A root that is an interior page with no cell becomes its only child: the
/// child content is written to the root page, and the child page is freed.
/// A root leaf with no cell stays.
fn collapse_root(pager: &mut Pager, root: u32) -> Result<()> {
    if let IndexPage::Interior { cells, right_child } = read_index(pager, root)? {
        if cells.is_empty() {
            let child = read_index(pager, right_child)?;
            let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
            let bytes = child
                .encode(root, size, usable)
                .ok_or(Error::Corrupt("the child page is too large".into()))?;
            pager.write_page(root, bytes)?;
            pager.free_page(right_child)?;
        }
    }
    Ok(())
}

/// Remove an entry from the index B-tree with the root page `root`. `key` is
/// the whole entry: the values of the index, and the rowid as the last value.
/// Returns `false`, and changes nothing, when the tree has no entry equal to
/// `key`.
pub fn delete_index_key(pager: &mut Pager, root: u32, key: &[Value]) -> Result<bool> {
    if matches!(remove_key(pager, (root, root), key, 0)?, Outcome::Absent) {
        return Ok(false);
    }
    collapse_root(pager, root)?;
    Ok(true)
}
