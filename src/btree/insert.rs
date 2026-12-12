//! A new row in a table B-tree, and the split of a page that is full.

use super::cursor::MAX_DEPTH;
use super::page::{local_payload_size, InteriorCell, LeafCell, TablePage};
use crate::error::{Error, Result};
use crate::storage::Pager;

pub(super) fn too_deep(root: u32) -> Error {
    Error::Corrupt(format!(
        "the B-tree with root page {root} is deeper than {MAX_DEPTH} pages: a cycle of pages"
    ))
}

pub(super) fn read(pager: &mut Pager, number: u32) -> Result<TablePage> {
    let bytes = pager.read_page(number)?;
    TablePage::parse(&bytes, number, pager.usable_size())
}

/// The largest rowid in the table with the root page `root`. `None` for a
/// table without rows.
pub fn max_rowid(pager: &mut Pager, root: u32) -> Result<Option<i64>> {
    let mut number = root;
    for _ in 0..MAX_DEPTH {
        match read(pager, number)? {
            TablePage::Leaf(cells) => return Ok(cells.last().map(|cell| cell.rowid)),
            TablePage::Interior { right_child, .. } => number = right_child,
        }
    }
    Err(too_deep(root))
}

/// The rowid for a new row of a table that rsqlite keeps for itself (the
/// schema, `sqlite_sequence`): one more than the largest one. Only a damaged
/// table has the largest integer there.
pub fn next_rowid(pager: &mut Pager, root: u32) -> Result<i64> {
    let largest = max_rowid(pager, root)?.unwrap_or(0);
    largest.checked_add(1).ok_or_else(|| {
        Error::Corrupt(format!(
            "the table with root page {root} has the largest rowid"
        ))
    })
}

/// Write the part of a payload that is not in the leaf to new overflow
/// pages. Returns the first page, or 0 when `rest` is empty.
pub(super) fn write_overflow(pager: &mut Pager, rest: &[u8]) -> Result<u32> {
    let size = pager.header().page_size as usize;
    let chunk = pager.usable_size() - 4;
    let mut numbers = Vec::new();
    for _ in rest.chunks(chunk) {
        numbers.push(pager.allocate_page()?);
    }
    for (index, part) in rest.chunks(chunk).enumerate() {
        let mut page = vec![0u8; size];
        let next = numbers.get(index + 1).copied().unwrap_or(0);
        page[..4].copy_from_slice(&next.to_be_bytes());
        page[4..4 + part.len()].copy_from_slice(part);
        pager.write_page(numbers[index], page)?;
    }
    Ok(numbers.first().copied().unwrap_or(0))
}

/// The positions where a list of cells is cut into pages. `sizes` has the
/// bytes that each cell uses, and a page holds `limit` bytes. A cell that is
/// larger than `limit` is alone in its page.
fn cuts(sizes: &[usize], limit: usize) -> Vec<usize> {
    let mut cuts = Vec::new();
    let mut used = 0;
    for (index, size) in sizes.iter().enumerate() {
        if used > 0 && used + size > limit {
            cuts.push(index);
            used = 0;
        }
        used += size;
    }
    cuts
}

/// Divide the content of a page that is too large. The result is the left
/// parts, each with the largest rowid below it, and the last part.
///
/// When the new row is the last row (`append`), the left parts are full,
/// because rows that come in rowid order then fill each page. In other cases
/// the parts have almost equal sizes.
fn divide(page: TablePage, usable: usize, append: bool) -> (Vec<(TablePage, i64)>, TablePage) {
    let sizes: Vec<usize> = page.cell_bytes().iter().map(|c| c.len() + 2).collect();
    match page {
        TablePage::Leaf(cells) => {
            let capacity = usable - 8;
            let mut at = cuts(&sizes, capacity);
            if !append {
                let total: usize = sizes.iter().sum();
                at = cuts(&sizes, total.div_ceil(at.len() + 1));
            }
            // All cells fit in one page that is not page 1.
            if at.is_empty() && cells.len() > 1 {
                at.push(cells.len() / 2);
            }
            let mut lefts = Vec::new();
            let mut cells = cells.into_iter();
            let mut start = 0;
            for end in at {
                let part: Vec<LeafCell> = cells.by_ref().take(end - start).collect();
                start = end;
                let key = part[part.len() - 1].rowid;
                lefts.push((TablePage::Leaf(part), key));
            }
            (lefts, TablePage::Leaf(cells.collect()))
        }
        TablePage::Interior {
            mut cells,
            right_child,
        } => {
            let right = cells.split_off(cells.len() / 2 + 1);
            let middle = cells.remove(cells.len() - 1);
            let left = TablePage::Interior {
                cells,
                right_child: middle.left_child,
            };
            let last = TablePage::Interior {
                cells: right,
                right_child,
            };
            (vec![(left, middle.key)], last)
        }
    }
}

/// Write `page` as page `number`. When the content does not fit, divide it.
///
/// A page that is not the root keeps the last part, and the result has one
/// cell for each new page on its left: the parent adds them before its
/// pointer to this page. A root keeps its page number: all parts go to new
/// pages and the root points to them.
pub(super) fn store(
    pager: &mut Pager,
    number: u32,
    page: TablePage,
    is_root: bool,
    append: bool,
) -> Result<Vec<InteriorCell>> {
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    if let Some(bytes) = page.encode(number, size, usable) {
        pager.write_page(number, bytes)?;
        return Ok(Vec::new());
    }
    let fit = |bytes: Option<Vec<u8>>| bytes.ok_or(Error::Corrupt("a part is too large".into()));
    let (lefts, last) = divide(page, usable, append);
    let mut cells = Vec::new();
    for (part, key) in lefts {
        let left_child = pager.allocate_page()?;
        pager.write_page(left_child, fit(part.encode(left_child, size, usable))?)?;
        cells.push(InteriorCell { left_child, key });
    }
    if !is_root {
        pager.write_page(number, fit(last.encode(number, size, usable))?)?;
        return Ok(cells);
    }
    let right_child = pager.allocate_page()?;
    pager.write_page(right_child, fit(last.encode(right_child, size, usable))?)?;
    let root = TablePage::Interior { cells, right_child };
    pager.write_page(number, fit(root.encode(number, size, usable))?)?;
    Ok(Vec::new())
}

/// Add the row to the tree below page `number`. `None` when the rowid is in
/// the tree. In other cases, the cells that the parent must add.
fn insert_at(
    pager: &mut Pager,
    (root, number): (u32, u32),
    rowid: i64,
    payload: &[u8],
    depth: usize,
) -> Result<Option<Vec<InteriorCell>>> {
    if depth >= MAX_DEPTH {
        return Err(too_deep(root));
    }
    match read(pager, number)? {
        TablePage::Leaf(mut cells) => {
            let Err(at) = cells.binary_search_by_key(&rowid, |cell| cell.rowid) else {
                return Ok(None);
            };
            let local = local_payload_size(pager.usable_size(), payload.len());
            let cell = LeafCell {
                rowid,
                payload_size: payload.len(),
                local: payload[..local].to_vec(),
                overflow: write_overflow(pager, &payload[local..])?,
            };
            let append = at == cells.len();
            cells.insert(at, cell);
            store(pager, number, TablePage::Leaf(cells), depth == 0, append).map(Some)
        }
        TablePage::Interior {
            mut cells,
            right_child,
        } => {
            let at = cells.partition_point(|cell| cell.key < rowid);
            let child = cells.get(at).map_or(right_child, |cell| cell.left_child);
            match insert_at(pager, (root, child), rowid, payload, depth + 1)? {
                Some(added) if !added.is_empty() => {
                    cells.splice(at..at, added);
                    let page = TablePage::Interior { cells, right_child };
                    store(pager, number, page, depth == 0, false).map(Some)
                }
                other => Ok(other),
            }
        }
    }
}

/// Add a row that the table has no row for: the caller found no row with
/// `rowid`. A damaged table can have a row that a search did not find (its
/// rowids are not in order), and this is `Error::Corrupt`.
pub fn insert_new_row(pager: &mut Pager, root: u32, rowid: i64, payload: &[u8]) -> Result<()> {
    if insert_row(pager, root, rowid, payload)? {
        return Ok(());
    }
    Err(Error::Corrupt(format!(
        "the table with root page {root} has the row {rowid}, but a search did not find it"
    )))
}

/// Add a row to the table with the root page `root`. `payload` is the record
/// of the row. Returns `false`, and changes nothing, when the table has a
/// row with this rowid.
pub fn insert_row(pager: &mut Pager, root: u32, rowid: i64, payload: &[u8]) -> Result<bool> {
    Ok(insert_at(pager, (root, root), rowid, payload, 0)?.is_some())
}
