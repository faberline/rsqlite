//! A cursor that visits every row of a table B-tree in rowid order.

use super::page::{LeafCell, TablePage};
use crate::error::{Error, Result};
use crate::storage::Pager;

/// The largest depth of a B-tree. A tree of this depth holds more rows than a
/// database file can hold, so a deeper path means a cycle of pages.
pub(super) const MAX_DEPTH: usize = 20;

struct Frame {
    page: TablePage,
    next: usize,
}

/// A position in one table B-tree. It holds one page for each level of the
/// tree, and not the whole table.
pub struct TableCursor {
    root: u32,
    started: bool,
    /// The pages that the cursor entered since the start or the last seek.
    visited: u64,
    stack: Vec<Frame>,
}

/// Read the whole payload of a leaf cell: the local part and the overflow
/// pages.
pub fn read_payload(pager: &mut Pager, cell: &LeafCell) -> Result<Vec<u8>> {
    if cell.local.len() == cell.payload_size {
        return Ok(cell.local.clone());
    }
    let usable = pager.usable_size();
    if cell.payload_size as u64 > u64::from(pager.page_count()) * usable as u64 {
        return Err(Error::Corrupt(format!(
            "row {}: the payload is larger than the database",
            cell.rowid
        )));
    }
    let mut payload = cell.local.clone();
    let mut next = cell.overflow;
    while payload.len() < cell.payload_size {
        if next == 0 {
            return Err(Error::Corrupt(format!(
                "row {}: the overflow chain ends early",
                cell.rowid
            )));
        }
        let page = pager.read_page(next)?;
        next = u32::from_be_bytes([page[0], page[1], page[2], page[3]]);
        let take = (cell.payload_size - payload.len()).min(usable - 4);
        payload.extend_from_slice(&page[4..4 + take]);
    }
    Ok(payload)
}

impl TableCursor {
    /// A cursor before the first row of the table with the root page `root`.
    pub fn new(root: u32) -> TableCursor {
        TableCursor {
            root,
            started: false,
            visited: 0,
            stack: Vec::new(),
        }
    }

    fn push(&mut self, pager: &mut Pager, number: u32) -> Result<()> {
        if self.stack.len() >= MAX_DEPTH {
            return Err(Error::Corrupt(format!(
                "the B-tree with root page {} is deeper than {MAX_DEPTH} pages: a cycle of pages",
                self.root
            )));
        }
        // A scan enters each page of a valid tree once, so a scan that
        // enters more pages than the file has follows pages that are shared
        // by two cells: it would read the same rows again and again.
        self.visited += 1;
        if self.visited > u64::from(pager.page_count()) {
            return Err(Error::Corrupt(format!(
                "the B-tree with root page {} has more pages than the file: a cycle of pages or pages that two cells share",
                self.root
            )));
        }
        let bytes = pager.read_page(number)?;
        let page = TablePage::parse(&bytes, number, pager.usable_size())?;
        self.stack.push(Frame { page, next: 0 });
        Ok(())
    }

    /// Put the cursor before the first row whose rowid is `>= rowid`. The
    /// next `next_row` call gives that row, or `None` when there is none.
    pub fn seek(&mut self, pager: &mut Pager, rowid: i64) -> Result<()> {
        self.started = true;
        self.stack.clear();
        self.visited = 0;
        let mut number = self.root;
        loop {
            self.push(pager, number)?;
            let frame = self.stack.last_mut().expect("the frame was pushed");
            match &frame.page {
                TablePage::Leaf(cells) => {
                    frame.next = cells
                        .iter()
                        .position(|cell| cell.rowid >= rowid)
                        .unwrap_or(cells.len());
                    return Ok(());
                }
                TablePage::Interior { cells, right_child } => {
                    match cells.iter().position(|cell| cell.key >= rowid) {
                        Some(i) => {
                            frame.next = i + 1;
                            number = cells[i].left_child;
                        }
                        None => {
                            frame.next = cells.len() + 1;
                            number = *right_child;
                        }
                    }
                }
            }
        }
    }

    /// The next row: its rowid and its payload. `None` after the last row.
    pub fn next_row(&mut self, pager: &mut Pager) -> Result<Option<(i64, Vec<u8>)>> {
        if !self.started {
            self.started = true;
            self.push(pager, self.root)?;
        }
        while let Some(frame) = self.stack.last_mut() {
            let index = frame.next;
            frame.next += 1;
            let child = match &frame.page {
                TablePage::Leaf(cells) => match cells.get(index) {
                    Some(cell) => return Ok(Some((cell.rowid, read_payload(pager, cell)?))),
                    None => None,
                },
                TablePage::Interior { cells, right_child } => match cells.get(index) {
                    Some(cell) => Some(cell.left_child),
                    None if index == cells.len() => Some(*right_child),
                    None => None,
                },
            };
            match child {
                Some(number) => self.push(pager, number)?,
                None => {
                    self.stack.pop();
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::btree::page::{local_payload_size, InteriorCell};
    use crate::format::Header;
    use crate::storage::MemStorage;

    const SIZE: usize = 512;

    fn leaf(rowids: &[i64]) -> TablePage {
        TablePage::Leaf(
            rowids
                .iter()
                .map(|rowid| LeafCell {
                    rowid: *rowid,
                    payload_size: 2,
                    local: vec![*rowid as u8; 2],
                    overflow: 0,
                })
                .collect(),
        )
    }

    fn interior(children: &[(u32, i64)], right_child: u32) -> TablePage {
        TablePage::Interior {
            cells: children
                .iter()
                .map(|(left_child, key)| InteriorCell {
                    left_child: *left_child,
                    key: *key,
                })
                .collect(),
            right_child,
        }
    }

    /// A database from pages. Page 1 is an empty leaf.
    fn pager(pages: Vec<Vec<u8>>) -> Pager {
        let header = Header::new(SIZE as u32, pages.len() as u32 + 1);
        let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
        bytes[..100].copy_from_slice(&header.to_bytes());
        for page in pages {
            assert_eq!(page.len(), SIZE);
            bytes.extend(page);
        }
        Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
    }

    fn encode(page: TablePage, number: u32) -> Vec<u8> {
        page.encode(number, SIZE, SIZE).unwrap()
    }

    fn rows(pager: &mut Pager, root: u32) -> Result<Vec<i64>> {
        let mut cursor = TableCursor::new(root);
        let mut rowids = Vec::new();
        while let Some((rowid, _)) = cursor.next_row(pager)? {
            rowids.push(rowid);
        }
        // The cursor stays at the end.
        assert_eq!(cursor.next_row(pager)?, None);
        Ok(rowids)
    }

    #[test]
    fn an_empty_root_has_no_rows() {
        let mut pager = pager(Vec::new());
        assert_eq!(rows(&mut pager, 1).unwrap(), Vec::<i64>::new());
    }

    #[test]
    fn a_tree_of_three_levels_is_read_in_order() {
        // Page 2 is the root. Pages 3 and 4 are interior. Pages 5 to 8 are
        // leaves.
        let mut pager = pager(vec![
            encode(interior(&[(3, 4)], 4), 2),
            encode(interior(&[(5, 2)], 6), 3),
            encode(interior(&[(7, 6)], 8), 4),
            encode(leaf(&[1, 2]), 5),
            encode(leaf(&[3, 4]), 6),
            encode(leaf(&[5, 6]), 7),
            encode(leaf(&[7, 8]), 8),
        ]);
        assert_eq!(rows(&mut pager, 2).unwrap(), vec![1, 2, 3, 4, 5, 6, 7, 8]);
        let mut cursor = TableCursor::new(2);
        assert_eq!(cursor.next_row(&mut pager).unwrap(), Some((1, vec![1, 1])));
    }

    fn overflow_page(next: u32, fill: u8) -> Vec<u8> {
        let mut page = vec![fill; SIZE];
        page[..4].copy_from_slice(&next.to_be_bytes());
        page
    }

    fn big_cell(payload_size: usize, overflow: u32) -> TablePage {
        TablePage::Leaf(vec![LeafCell {
            rowid: 1,
            payload_size,
            local: vec![0xaa; local_payload_size(SIZE, payload_size)],
            overflow,
        }])
    }

    #[test]
    fn an_overflow_chain_is_joined() {
        // 39 + (1200 - 39) % 508 = 184 local bytes, then 508 + 508.
        let mut pager = pager(vec![
            encode(big_cell(1200, 4), 2),
            overflow_page(0, 0xcc),
            overflow_page(3, 0xbb),
        ]);
        let mut cursor = TableCursor::new(2);
        let (rowid, payload) = cursor.next_row(&mut pager).unwrap().unwrap();
        assert_eq!(rowid, 1);
        let mut want = vec![0xaa; 184];
        want.extend([0xbb; 508]);
        want.extend([0xcc; 508]);
        assert_eq!(payload, want);
    }

    #[test]
    fn a_chain_that_ends_early_is_corrupt() {
        let mut pager = pager(vec![encode(big_cell(1200, 3), 2), overflow_page(0, 1)]);
        let err = rows(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("overflow chain ends early"));
    }

    #[test]
    fn an_overflow_page_out_of_range_is_corrupt() {
        let mut pager = pager(vec![
            encode(big_cell(1200, 99), 2),
            overflow_page(0, 0),
            overflow_page(0, 0),
        ]);
        let err = rows(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("page 99 is out of range"));
    }

    #[test]
    fn a_cycle_of_overflow_pages_ends() {
        // The chain points at itself. The payload size is the limit.
        let mut pager = pager(vec![encode(big_cell(1500, 3), 2), overflow_page(3, 1)]);
        let (_, payload) = TableCursor::new(2).next_row(&mut pager).unwrap().unwrap();
        assert_eq!(payload.len(), 1500);
        // A payload size that the database cannot hold.
        let mut pager = self::pager(vec![encode(big_cell(1 << 30, 3), 2), overflow_page(3, 1)]);
        let err = rows(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("larger than the database"));
    }

    #[test]
    fn a_child_page_out_of_range_is_corrupt() {
        let mut pager1 = pager(vec![
            encode(interior(&[(50, 4)], 3), 2),
            encode(leaf(&[9]), 3),
        ]);
        assert!(rows(&mut pager1, 2)
            .unwrap_err()
            .to_string()
            .contains("page 50 is out of range"));
        let mut pager2 = pager(vec![
            encode(interior(&[(3, 4)], 0), 2),
            encode(leaf(&[1]), 3),
        ]);
        assert!(rows(&mut pager2, 2)
            .unwrap_err()
            .to_string()
            .contains("page 0 is out of range"));
    }

    #[test]
    fn a_cycle_of_interior_pages_is_corrupt() {
        let mut pager = pager(vec![
            encode(interior(&[(3, 4)], 3), 2),
            encode(interior(&[(2, 4)], 2), 3),
        ]);
        let err = rows(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("a cycle of pages"), "{err}");
    }

    #[test]
    fn a_tree_of_more_than_20_levels_is_corrupt() {
        // Pages 2 to 22 are interior pages that lead to page 23. Each page
        // is entered once, so the page count does not stop the scan: the
        // depth limit does.
        let mut pages = Vec::new();
        for number in 2..=22u32 {
            pages.push(encode(interior(&[(number + 1, 5)], number + 1), number));
        }
        pages.push(encode(leaf(&[1]), 23));
        let mut pager = pager(pages);
        let err = rows(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("deeper than 20"), "{err}");
    }

    #[test]
    fn pages_that_two_cells_share_are_corrupt() {
        // Fault of the fuzz target `open`: a tree where each interior cell
        // has the same child page gave each row again and again, and a tree
        // of four levels gave 80 million rows. A scan of a valid tree enters
        // each page once, and the file has 3 pages.
        let mut pager = pager(vec![
            encode(interior(&[(3, 2), (3, 4)], 3), 2),
            encode(leaf(&[1, 2]), 3),
        ]);
        let err = rows(&mut pager, 2).unwrap_err();
        assert!(
            err.to_string().contains("pages that two cells share"),
            "{err}"
        );
        // A valid tree with one more page is read to the end.
        let mut pager = self::pager(vec![
            encode(interior(&[(3, 2)], 4), 2),
            encode(leaf(&[1, 2]), 3),
            encode(leaf(&[3, 4]), 4),
        ]);
        assert_eq!(rows(&mut pager, 2).unwrap(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn a_root_that_is_not_a_table_page_is_corrupt() {
        let mut pager = pager(vec![overflow_page(0, 0)]);
        let err = rows(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("invalid page type"), "{err}");
    }

    /// The rowids that a seek and the rows after it give.
    fn from_seek(pager: &mut Pager, root: u32, rowid: i64) -> Result<Option<i64>> {
        let mut cursor = TableCursor::new(root);
        cursor.seek(pager, rowid)?;
        Ok(cursor.next_row(pager)?.map(|(rowid, _)| rowid))
    }

    #[test]
    fn seek_finds_the_first_row_not_less() {
        // The tree of `a_tree_of_three_levels_is_read_in_order`: rows 1 to 8.
        let mut pager = pager(vec![
            encode(interior(&[(3, 4)], 4), 2),
            encode(interior(&[(5, 2)], 6), 3),
            encode(interior(&[(7, 6)], 8), 4),
            encode(leaf(&[1, 2]), 5),
            encode(leaf(&[3, 4]), 6),
            encode(leaf(&[5, 6]), 7),
            encode(leaf(&[7, 8]), 8),
        ]);
        let cases = [
            (0, Some(1)), // less than every row
            (1, Some(1)),
            (2, Some(2)), // equal to an interior key
            (3, Some(3)),
            (4, Some(4)), // equal to an interior key
            (5, Some(5)), // between two keys
            (6, Some(6)), // equal to an interior key
            (8, Some(8)),
            (9, None), // larger than every row
        ];
        for (seek, want) in cases {
            assert_eq!(from_seek(&mut pager, 2, seek).unwrap(), want, "seek {seek}");
        }
        // The rows after a seek continue in order to the last row.
        let mut cursor = TableCursor::new(2);
        cursor.seek(&mut pager, 5).unwrap();
        let mut rest = Vec::new();
        while let Some((rowid, _)) = cursor.next_row(&mut pager).unwrap() {
            rest.push(rowid);
        }
        assert_eq!(rest, vec![5, 6, 7, 8]);
    }

    #[test]
    fn seek_in_a_gap_of_a_leaf() {
        let mut pager = pager(vec![encode(leaf(&[1, 3, 5]), 2)]);
        assert_eq!(from_seek(&mut pager, 2, 2).unwrap(), Some(3));
        assert_eq!(from_seek(&mut pager, 2, 4).unwrap(), Some(5));
        assert_eq!(from_seek(&mut pager, 2, 6).unwrap(), None);
    }

    #[test]
    fn seek_in_a_cycle_is_corrupt() {
        let mut pager = pager(vec![
            encode(interior(&[(3, 4)], 3), 2),
            encode(interior(&[(2, 4)], 2), 3),
        ]);
        let err = from_seek(&mut pager, 2, 0).unwrap_err();
        assert!(err.to_string().contains("a cycle of pages"), "{err}");
    }
}
