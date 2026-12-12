//! A new entry in an index B-tree, and the split of a page that is full.
//!
//! An index B-tree is not a B+ tree: an interior cell is an entry of the
//! index, and it is not repeated in a leaf.

use std::cmp::Ordering;

use super::cursor::MAX_DEPTH;
use super::index_cursor::{compare_index_keys, read_index_payload};
use super::index_page::{index_local_payload_size, IndexCell, IndexPage};
use super::insert::{too_deep, write_overflow};
use crate::error::{Error, Result};
use crate::format::{decode_record, encode_record, TextEncoding};
use crate::storage::Pager;
use crate::value::Value;

/// A page that was divided. `middle` is the cell that goes up to the parent,
/// and its `left_child` is the page that keeps the left part. `right` is the
/// new page of the right part.
pub(super) struct Split {
    pub middle: IndexCell,
    pub right: u32,
}

/// Decode the index page `number`.
pub(super) fn read_index(pager: &mut Pager, number: u32) -> Result<IndexPage> {
    let bytes = pager.read_page(number)?;
    IndexPage::parse(&bytes, number, pager.usable_size())
}

/// The order of two entries: the values, then a shorter entry first.
pub(super) fn compare_entries(stored: &[Value], key: &[Value]) -> Ordering {
    compare_index_keys(stored, key, &[]).then(stored.len().cmp(&key.len()))
}

/// The values of an entry, with its rowid as the last value.
pub(super) fn entry_values(pager: &mut Pager, cell: &IndexCell) -> Result<Vec<Value>> {
    let payload = read_index_payload(pager, cell)?;
    decode_record(&payload, TextEncoding::Utf8)
}

/// A new cell for `key`. Its payload is written to overflow pages when it does
/// not fit in the page.
fn make_cell(pager: &mut Pager, key: &[Value]) -> Result<IndexCell> {
    let payload = encode_record(key);
    let local = index_local_payload_size(pager.usable_size(), payload.len());
    Ok(IndexCell {
        left_child: 0,
        payload_size: payload.len(),
        local: payload[..local].to_vec(),
        overflow: write_overflow(pager, &payload[local..])?,
    })
}

/// Where `key` goes among `cells`: before the first cell that is larger, or
/// at the end. `None` when a cell has the same entry. The cells are in order,
/// so a binary search reads the entries of a few cells only.
fn place(pager: &mut Pager, cells: &[IndexCell], key: &[Value]) -> Result<Option<usize>> {
    let (mut low, mut high) = (0, cells.len());
    while low < high {
        let middle = low + (high - low) / 2;
        match compare_entries(&entry_values(pager, &cells[middle])?, key) {
            Ordering::Less => low = middle + 1,
            Ordering::Equal => return Ok(None),
            Ordering::Greater => high = middle,
        }
    }
    Ok(Some(low))
}

/// Cut the cells of a page that is too large. The left part has the cells
/// before the cut, the cell at the cut moves up, and the right part has the
/// cells after it. Both parts have at least one cell.
pub(super) fn divide(page: IndexPage) -> Result<(IndexPage, IndexCell, IndexPage)> {
    let sizes: Vec<usize> = page
        .cell_bytes()
        .iter()
        .map(|bytes| bytes.len() + 2)
        .collect();
    let total: usize = sizes.iter().sum();
    let last = sizes
        .len()
        .checked_sub(2)
        .filter(|last| *last >= 1)
        .ok_or(Error::Corrupt(
            "an index page with fewer than 3 cells is too large".into(),
        ))?;
    // The largest cut whose left part holds at most half of the bytes.
    let cut = (1..=last)
        .take_while(|cut| 2 * sizes[..*cut].iter().sum::<usize>() <= total)
        .last()
        .unwrap_or(1);
    Ok(match page {
        IndexPage::Leaf(mut cells) => {
            let mut right = cells.split_off(cut);
            let middle = right.remove(0);
            (IndexPage::Leaf(cells), middle, IndexPage::Leaf(right))
        }
        IndexPage::Interior {
            mut cells,
            right_child,
        } => {
            let mut right = cells.split_off(cut);
            let middle = right.remove(0);
            let left = IndexPage::Interior {
                cells,
                right_child: middle.left_child,
            };
            let right = IndexPage::Interior {
                cells: right,
                right_child,
            };
            (left, middle, right)
        }
    })
}

/// Write `page` as page `number`. When the content does not fit, divide it.
///
/// A page that is not the root keeps the left part, and the right part goes
/// to a new page; the caller adds the middle cell to its parent. A root keeps
/// its page number: both parts go to new pages and the root points to them.
pub(super) fn store(
    pager: &mut Pager,
    number: u32,
    page: IndexPage,
    is_root: bool,
) -> Result<Option<Split>> {
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    if let Some(bytes) = page.encode(number, size, usable) {
        pager.write_page(number, bytes)?;
        return Ok(None);
    }
    let fit = |part: &IndexPage, at: u32| {
        part.encode(at, size, usable)
            .ok_or(Error::Corrupt("a part is too large".into()))
    };
    let (left, middle, right) = divide(page)?;
    if !is_root {
        pager.write_page(number, fit(&left, number)?)?;
        let right_page = pager.allocate_page()?;
        pager.write_page(right_page, fit(&right, right_page)?)?;
        let middle = IndexCell {
            left_child: number,
            ..middle
        };
        return Ok(Some(Split {
            middle,
            right: right_page,
        }));
    }
    let left_page = pager.allocate_page()?;
    let right_page = pager.allocate_page()?;
    pager.write_page(left_page, fit(&left, left_page)?)?;
    pager.write_page(right_page, fit(&right, right_page)?)?;
    let middle = IndexCell {
        left_child: left_page,
        ..middle
    };
    let root = IndexPage::Interior {
        cells: vec![middle],
        right_child: right_page,
    };
    pager.write_page(number, fit(&root, number)?)?;
    Ok(None)
}

/// Add `key` below page `number`. `None` when an entry of the tree is equal to
/// `key`, and nothing changes. `Some(None)` when the key is added and no page
/// is divided. `Some(Some(split))` when the page `number` is divided.
fn insert_at(
    pager: &mut Pager,
    (root, number): (u32, u32),
    key: &[Value],
    depth: usize,
) -> Result<Option<Option<Split>>> {
    if depth >= MAX_DEPTH {
        return Err(too_deep(root));
    }
    let is_root = depth == 0;
    match read_index(pager, number)? {
        IndexPage::Leaf(mut cells) => {
            let Some(at) = place(pager, &cells, key)? else {
                return Ok(None);
            };
            let cell = make_cell(pager, key)?;
            cells.insert(at, cell);
            store(pager, number, IndexPage::Leaf(cells), is_root).map(Some)
        }
        IndexPage::Interior {
            mut cells,
            mut right_child,
        } => {
            let Some(at) = place(pager, &cells, key)? else {
                return Ok(None);
            };
            let child = cells.get(at).map_or(right_child, |cell| cell.left_child);
            match insert_at(pager, (root, child), key, depth + 1)? {
                None => Ok(None),
                Some(None) => Ok(Some(None)),
                Some(Some(split)) => {
                    // The old child is now the left of `split.middle`, and the
                    // pointer after it goes to the new right part.
                    cells.insert(at, split.middle);
                    match cells.get_mut(at + 1) {
                        Some(cell) => cell.left_child = split.right,
                        None => right_child = split.right,
                    }
                    let page = IndexPage::Interior { cells, right_child };
                    store(pager, number, page, is_root).map(Some)
                }
            }
        }
    }
}

/// Add an entry to the index B-tree with the root page `root`. `key` has the
/// values of the index and the rowid of the row as its last value. Returns
/// `false`, and changes nothing, when an entry of the index is equal to `key`.
pub fn insert_index_key(pager: &mut Pager, root: u32, key: &[Value]) -> Result<bool> {
    Ok(insert_at(pager, (root, root), key, 0)?.is_some())
}
