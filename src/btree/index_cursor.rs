//! A cursor that visits every entry of an index B-tree in key order.

use std::cmp::Ordering;

use super::cursor::MAX_DEPTH;
use super::index_page::{IndexCell, IndexPage};
use crate::error::{Error, Result};
use crate::exec::{compare_values, convert_for_affinity};
use crate::format::{decode_record, TextEncoding};
use crate::sql::Affinity;
use crate::storage::Pager;
use crate::value::Value;

/// A position in one index B-tree. It holds one page for each level of the
/// tree, and not the whole index.
pub struct IndexCursor {
    root: u32,
    started: bool,
    /// The pages that the cursor entered since the start or the last seek.
    visited: u64,
    stack: Vec<Frame>,
}

struct Frame {
    page: IndexPage,
    next: usize,
}

/// What the next step of a frame does.
enum Step {
    /// Go down into this child page.
    Down(u32),
    /// Give this entry.
    Entry(IndexCell),
    /// The frame is done.
    Pop,
}

/// Read the whole payload of an index entry: the local part and the overflow
/// pages.
pub(super) fn read_index_payload(pager: &mut Pager, cell: &IndexCell) -> Result<Vec<u8>> {
    if cell.local.len() == cell.payload_size {
        return Ok(cell.local.clone());
    }
    let usable = pager.usable_size();
    if cell.payload_size as u64 > u64::from(pager.page_count()) * usable as u64 {
        return Err(Error::Corrupt(
            "index entry: the payload is larger than the database".into(),
        ));
    }
    let mut payload = cell.local.clone();
    let mut next = cell.overflow;
    while payload.len() < cell.payload_size {
        if next == 0 {
            return Err(Error::Corrupt(
                "index entry: the overflow chain ends early".into(),
            ));
        }
        let page = pager.read_page(next)?;
        next = u32::from_be_bytes([page[0], page[1], page[2], page[3]]);
        let take = (cell.payload_size - payload.len()).min(usable - 4);
        payload.extend_from_slice(&page[4..4 + take]);
    }
    Ok(payload)
}

/// The key values and the rowid of an entry. The last value of the record is
/// the rowid of the row.
fn read_entry(pager: &mut Pager, cell: &IndexCell) -> Result<(Vec<Value>, i64)> {
    let payload = read_index_payload(pager, cell)?;
    let mut values = decode_record(&payload, TextEncoding::Utf8)?;
    let count = values.len();
    match values.pop() {
        Some(Value::Integer(rowid)) => Ok((values, rowid)),
        _ => Err(Error::Corrupt(format!("index entry {count} has no rowid"))),
    }
}

impl IndexCursor {
    /// A cursor before the first entry of the index with the root page `root`.
    pub fn new(root: u32) -> IndexCursor {
        IndexCursor {
            root,
            started: false,
            visited: 0,
            stack: Vec::new(),
        }
    }

    /// The next entry: its key values and its rowid. `None` after the last
    /// entry.
    pub fn next_entry(&mut self, pager: &mut Pager) -> Result<Option<(Vec<Value>, i64)>> {
        if !self.started {
            self.started = true;
            self.push(pager, self.root)?;
        }
        while let Some(frame) = self.stack.last_mut() {
            let step = frame.next;
            frame.next += 1;
            let action = match &frame.page {
                IndexPage::Leaf(cells) => match cells.get(step) {
                    Some(cell) => Step::Entry(cell.clone()),
                    None => Step::Pop,
                },
                IndexPage::Interior { cells, right_child } => {
                    let n = cells.len();
                    if step < 2 * n && step % 2 == 0 {
                        Step::Down(cells[step / 2].left_child)
                    } else if step < 2 * n {
                        Step::Entry(cells[step / 2].clone())
                    } else if step == 2 * n {
                        Step::Down(*right_child)
                    } else {
                        Step::Pop
                    }
                }
            };
            match action {
                Step::Down(number) => self.push(pager, number)?,
                Step::Entry(cell) => return Ok(Some(read_entry(pager, &cell)?)),
                Step::Pop => {
                    self.stack.pop();
                }
            }
        }
        Ok(None)
    }

    /// Put the cursor before the first entry whose key is not less than
    /// `probe`. The next `next_entry` call gives that entry.
    pub fn seek(
        &mut self,
        pager: &mut Pager,
        probe: &[Value],
        affinities: &[Affinity],
    ) -> Result<()> {
        self.started = true;
        self.stack.clear();
        self.visited = 0;
        let mut number = self.root;
        loop {
            self.push(pager, number)?;
            let frame = self.stack.last_mut().expect("the frame was pushed");
            match &frame.page {
                IndexPage::Leaf(cells) => {
                    frame.next = first_not_less(pager, cells, probe, affinities)?;
                    return Ok(());
                }
                IndexPage::Interior { cells, right_child } => {
                    let n = cells.len();
                    let i = first_not_less(pager, cells, probe, affinities)?;
                    if i < n {
                        // Steps `2 * i` and `2 * i + 1` are the left child of
                        // cell `i` and cell `i`; the child is entered now.
                        frame.next = 2 * i + 1;
                        number = cells[i].left_child;
                    } else {
                        frame.next = 2 * n + 1;
                        number = *right_child;
                    }
                }
            }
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
        let page = IndexPage::parse(&bytes, number, pager.usable_size())?;
        self.stack.push(Frame { page, next: 0 });
        Ok(())
    }
}

/// The index of the first cell whose key is not less than `probe`, or the
/// number of cells when every key is less. The cells are in order, so a
/// binary search reads the keys of a few cells only.
fn first_not_less(
    pager: &mut Pager,
    cells: &[IndexCell],
    probe: &[Value],
    affinities: &[Affinity],
) -> Result<usize> {
    let (mut low, mut high) = (0, cells.len());
    while low < high {
        let middle = low + (high - low) / 2;
        let (key, _) = read_entry(pager, &cells[middle])?;
        if compare_index_keys(&key, probe, affinities) == Ordering::Less {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    Ok(low)
}

/// Compare a stored index key with a probe. The affinity of a column converts
/// the probe value of that column. A probe that is a prefix of the stored key
/// is equal to it.
pub fn compare_index_keys(stored: &[Value], probe: &[Value], affinities: &[Affinity]) -> Ordering {
    for (i, (stored, probe)) in stored.iter().zip(probe).enumerate() {
        let probe = match affinities.get(i) {
            Some(affinity) => convert_for_affinity(probe.clone(), *affinity),
            None => probe.clone(),
        };
        let order = compare_values(stored, &probe);
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::btree::page::TablePage;
    use crate::format::{encode_record, Header};
    use crate::storage::MemStorage;

    const SIZE: usize = 512;

    /// A database from pages. Page 1 is an empty table leaf.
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

    fn encode(page: IndexPage, number: u32) -> Vec<u8> {
        page.encode(number, SIZE, SIZE).unwrap()
    }

    /// An entry whose key is `a` and whose rowid is `rowid`.
    fn entry(a: i64, rowid: i64) -> IndexCell {
        let payload = encode_record(&[Value::Integer(a), Value::Integer(rowid)]);
        IndexCell {
            left_child: 0,
            payload_size: payload.len(),
            local: payload,
            overflow: 0,
        }
    }

    fn with_child(cell: IndexCell, left_child: u32) -> IndexCell {
        IndexCell { left_child, ..cell }
    }

    /// Every entry of the index, as key values and rowid.
    fn drain(pager: &mut Pager, root: u32) -> Result<Vec<(Vec<Value>, i64)>> {
        let mut cursor = IndexCursor::new(root);
        let mut entries = Vec::new();
        while let Some(found) = cursor.next_entry(pager)? {
            entries.push(found);
        }
        // The cursor stays at the end.
        assert_eq!(cursor.next_entry(pager)?, None);
        Ok(entries)
    }

    #[test]
    fn an_empty_root_has_no_entries() {
        let mut pager = pager(vec![encode(IndexPage::Leaf(Vec::new()), 2)]);
        assert_eq!(drain(&mut pager, 2).unwrap(), Vec::new());
    }

    #[test]
    fn a_tree_of_three_levels_is_read_in_order() {
        // Page 2 is the root. Pages 3 and 4 are interior and their cells have
        // keys too. Pages 5 to 8 are leaves. The rowid of key `a` is `a * 100`.
        let mut pager = pager(vec![
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(10, 1000), 3)],
                    right_child: 4,
                },
                2,
            ),
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(4, 400), 5)],
                    right_child: 6,
                },
                3,
            ),
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(16, 1600), 7)],
                    right_child: 8,
                },
                4,
            ),
            encode(IndexPage::Leaf(vec![entry(1, 100), entry(2, 200)]), 5),
            encode(IndexPage::Leaf(vec![entry(5, 500), entry(6, 600)]), 6),
            encode(IndexPage::Leaf(vec![entry(11, 1100), entry(12, 1200)]), 7),
            encode(IndexPage::Leaf(vec![entry(17, 1700), entry(18, 1800)]), 8),
        ]);
        let got: Vec<(i64, i64)> = drain(&mut pager, 2)
            .unwrap()
            .into_iter()
            .map(|(values, rowid)| {
                assert_eq!(values.len(), 1);
                let a = rowid / 100;
                assert_eq!(values, vec![Value::Integer(a)]);
                assert_eq!(rowid, a * 100);
                (a, rowid)
            })
            .collect();
        let keys: Vec<i64> = got.iter().map(|(a, _)| *a).collect();
        assert_eq!(keys, vec![1, 2, 4, 5, 6, 10, 11, 12, 16, 17, 18]);
    }

    #[test]
    fn a_tree_of_more_than_20_levels_is_corrupt() {
        // Pages 2 to 22 are interior pages that lead to page 23. Each page
        // is entered once, so the page count does not stop the scan: the
        // depth limit does.
        let mut pages = Vec::new();
        for number in 2..=22u32 {
            let cells = vec![with_child(entry(5, 500), number + 1)];
            let page = IndexPage::Interior {
                cells,
                right_child: number + 1,
            };
            pages.push(encode(page, number));
        }
        pages.push(encode(IndexPage::Leaf(vec![entry(1, 100)]), 23));
        let mut pager = pager(pages);
        let err = drain(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("deeper than 20"), "{err}");
    }

    #[test]
    fn pages_that_two_cells_share_are_corrupt() {
        // Fault of the fuzz target `open`: an index where each interior cell
        // has the same child page gave each entry again and again. A scan of
        // a valid tree enters each page once, and the file has 3 pages.
        let mut pager = pager(vec![
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(2, 200), 3), with_child(entry(4, 400), 3)],
                    right_child: 3,
                },
                2,
            ),
            encode(IndexPage::Leaf(vec![entry(1, 100)]), 3),
        ]);
        let err = drain(&mut pager, 2).unwrap_err();
        assert!(
            err.to_string().contains("pages that two cells share"),
            "{err}"
        );
    }

    fn overflow_page(next: u32, fill: u8) -> Vec<u8> {
        let mut page = vec![fill; SIZE];
        page[..4].copy_from_slice(&next.to_be_bytes());
        page
    }

    /// A leaf cell whose payload is `payload_size` bytes, the first of them
    /// local and the rest in the chain that starts at `overflow`.
    fn big_cell(payload_size: usize, overflow: u32) -> IndexCell {
        IndexCell {
            left_child: 0,
            payload_size,
            local: vec![0xaa; crate::btree::index_local_payload_size(SIZE, payload_size)],
            overflow,
        }
    }

    #[test]
    fn an_overflow_chain_is_joined() {
        let payload = encode_record(&[Value::Blob(vec![0xaa; 1190]), Value::Integer(7)]);
        let local = crate::btree::index_local_payload_size(SIZE, payload.len());
        // The rest of the payload in pages 3, 4 and 5, 508 bytes each.
        let rest = &payload[local..];
        let chunks: Vec<&[u8]> = rest.chunks(SIZE - 4).collect();
        let mut pages = vec![encode(
            IndexPage::Leaf(vec![IndexCell {
                left_child: 0,
                payload_size: payload.len(),
                local: payload[..local].to_vec(),
                overflow: 3,
            }]),
            2,
        )];
        for (i, chunk) in chunks.iter().enumerate() {
            let next = if i + 1 < chunks.len() {
                3 + i as u32 + 1
            } else {
                0
            };
            let mut page = vec![0u8; SIZE];
            page[..4].copy_from_slice(&next.to_be_bytes());
            page[4..4 + chunk.len()].copy_from_slice(chunk);
            pages.push(page);
        }
        let mut pager = pager(pages);
        assert_eq!(
            drain(&mut pager, 2).unwrap(),
            vec![(vec![Value::Blob(vec![0xaa; 1190])], 7)]
        );
    }

    #[test]
    fn a_chain_that_ends_early_is_corrupt() {
        let mut pager = pager(vec![
            encode(IndexPage::Leaf(vec![big_cell(1200, 3)]), 2),
            overflow_page(0, 1),
        ]);
        let err = drain(&mut pager, 2).unwrap_err();
        assert!(
            err.to_string().contains("overflow chain ends early"),
            "{err}"
        );
    }

    #[test]
    fn an_overflow_page_out_of_range_is_corrupt() {
        let mut pager = pager(vec![
            encode(IndexPage::Leaf(vec![big_cell(1200, 99)]), 2),
            overflow_page(0, 0),
            overflow_page(0, 0),
        ]);
        let err = drain(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("page 99 is out of range"), "{err}");
    }

    #[test]
    fn a_payload_larger_than_the_database_is_corrupt() {
        let mut pager = pager(vec![
            encode(IndexPage::Leaf(vec![big_cell(1 << 30, 3)]), 2),
            overflow_page(3, 1),
        ]);
        let err = drain(&mut pager, 2).unwrap_err();
        assert!(
            err.to_string().contains("larger than the database"),
            "{err}"
        );
    }

    #[test]
    fn a_child_page_out_of_range_is_corrupt() {
        let mut pager1 = pager(vec![
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(4, 1), 50)],
                    right_child: 3,
                },
                2,
            ),
            encode(IndexPage::Leaf(vec![entry(9, 9)]), 3),
        ]);
        let err = drain(&mut pager1, 2).unwrap_err();
        assert!(err.to_string().contains("page 50 is out of range"), "{err}");

        let mut pager2 = pager(vec![
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(4, 1), 3)],
                    right_child: 0,
                },
                2,
            ),
            encode(IndexPage::Leaf(vec![entry(1, 1)]), 3),
        ]);
        let err = drain(&mut pager2, 2).unwrap_err();
        assert!(err.to_string().contains("page 0 is out of range"), "{err}");
    }

    #[test]
    fn a_cycle_of_interior_pages_is_corrupt() {
        let mut pager = pager(vec![
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(4, 1), 3)],
                    right_child: 3,
                },
                2,
            ),
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(4, 2), 2)],
                    right_child: 2,
                },
                3,
            ),
        ]);
        let err = drain(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("a cycle of pages"), "{err}");
    }

    #[test]
    fn a_root_that_is_not_an_index_page_is_corrupt() {
        let mut pager = pager(vec![overflow_page(0, 0)]);
        let err = drain(&mut pager, 2).unwrap_err();
        assert!(err.to_string().contains("invalid page type"), "{err}");
    }

    #[test]
    fn an_entry_without_a_rowid_is_corrupt() {
        for values in [Vec::new(), vec![Value::Text("x".into())]] {
            let payload = encode_record(&values);
            let mut pager = pager(vec![encode(
                IndexPage::Leaf(vec![IndexCell {
                    left_child: 0,
                    payload_size: payload.len(),
                    local: payload,
                    overflow: 0,
                }]),
                2,
            )]);
            let err = drain(&mut pager, 2).unwrap_err();
            assert!(err.to_string().contains("has no rowid"), "{err}");
        }
    }

    #[test]
    fn keys_are_compared_value_by_value() {
        let key = |values: &[Value]| values.to_vec();
        assert_eq!(
            compare_index_keys(
                &key(&[Value::Integer(1), Value::Text("b".into())]),
                &key(&[Value::Integer(1), Value::Text("c".into())]),
                &[]
            ),
            Ordering::Less
        );
        assert_eq!(
            compare_index_keys(
                &key(&[Value::Integer(2)]),
                &key(&[Value::Integer(1), Value::Text("z".into())]),
                &[]
            ),
            Ordering::Greater
        );
        assert_eq!(
            compare_index_keys(&key(&[Value::Null]), &key(&[Value::Integer(0)]), &[]),
            Ordering::Less
        );
        assert_eq!(
            compare_index_keys(&key(&[Value::Real(1.0)]), &key(&[Value::Integer(1)]), &[]),
            Ordering::Equal
        );
        assert_eq!(
            compare_index_keys(
                &key(&[Value::Blob(vec![1])]),
                &key(&[Value::Text("a".into())]),
                &[]
            ),
            Ordering::Greater
        );
    }

    #[test]
    fn a_probe_that_is_a_prefix_is_equal() {
        assert_eq!(
            compare_index_keys(
                &[Value::Integer(1), Value::Integer(2)],
                &[Value::Integer(1)],
                &[]
            ),
            Ordering::Equal
        );
    }

    #[test]
    fn the_affinity_converts_the_probe() {
        // A text probe against an integer column becomes a number.
        assert_eq!(
            compare_index_keys(
                &[Value::Integer(5)],
                &[Value::Text("5".into())],
                &[Affinity::Integer]
            ),
            Ordering::Equal
        );
        // Without an affinity a number is less than text.
        assert_eq!(
            compare_index_keys(&[Value::Integer(5)], &[Value::Text("5".into())], &[]),
            Ordering::Less
        );
        // An integer probe against a text column becomes text.
        assert_eq!(
            compare_index_keys(
                &[Value::Text("5".into())],
                &[Value::Integer(5)],
                &[Affinity::Text]
            ),
            Ordering::Equal
        );
        // A blob column keeps the probe as it is.
        assert_eq!(
            compare_index_keys(
                &[Value::Blob(vec![1])],
                &[Value::Text("1".into())],
                &[Affinity::Blob]
            ),
            Ordering::Greater
        );
    }

    /// The key of the first entry that `seek` gives for `probe`.
    fn first_key_from(
        pager: &mut Pager,
        root: u32,
        probe: &[Value],
        affinities: &[Affinity],
    ) -> Result<Option<Value>> {
        let mut cursor = IndexCursor::new(root);
        cursor.seek(pager, probe, affinities)?;
        Ok(cursor
            .next_entry(pager)?
            .map(|(values, _)| values[0].clone()))
    }

    #[test]
    fn seek_finds_the_first_entry_not_less() {
        // The tree of `a_tree_of_three_levels_is_read_in_order`.
        let mut pager = pager(vec![
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(10, 1000), 3)],
                    right_child: 4,
                },
                2,
            ),
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(4, 400), 5)],
                    right_child: 6,
                },
                3,
            ),
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(16, 1600), 7)],
                    right_child: 8,
                },
                4,
            ),
            encode(IndexPage::Leaf(vec![entry(1, 100), entry(2, 200)]), 5),
            encode(IndexPage::Leaf(vec![entry(5, 500), entry(6, 600)]), 6),
            encode(IndexPage::Leaf(vec![entry(11, 1100), entry(12, 1200)]), 7),
            encode(IndexPage::Leaf(vec![entry(17, 1700), entry(18, 1800)]), 8),
        ]);
        let cases = [
            (0, Some(1)),
            (1, Some(1)),
            (3, Some(4)),
            (4, Some(4)),
            (10, Some(10)),
            (13, Some(16)),
            (18, Some(18)),
            (19, None),
        ];
        for (probe, want) in cases {
            let got = first_key_from(&mut pager, 2, &[Value::Integer(probe)], &[]).unwrap();
            assert_eq!(got, want.map(Value::Integer), "probe {probe}");
        }
        // After a seek the entries continue in key order.
        let mut cursor = IndexCursor::new(2);
        cursor.seek(&mut pager, &[Value::Integer(3)], &[]).unwrap();
        let mut keys = Vec::new();
        while let Some((values, _)) = cursor.next_entry(&mut pager).unwrap() {
            keys.push(values[0].clone());
        }
        let want: Vec<Value> = [4, 5, 6, 10, 11, 12, 16, 17, 18]
            .into_iter()
            .map(Value::Integer)
            .collect();
        assert_eq!(keys, want);
    }

    #[test]
    fn seek_uses_the_affinity() {
        let mut pager = pager(vec![encode(
            IndexPage::Leaf(vec![entry(4, 400), entry(5, 500), entry(6, 600)]),
            2,
        )]);
        let got = first_key_from(
            &mut pager,
            2,
            &[Value::Text("5".into())],
            &[Affinity::Integer],
        )
        .unwrap();
        assert_eq!(got, Some(Value::Integer(5)));
    }

    #[test]
    fn seek_in_a_cycle_is_corrupt() {
        let mut pager = pager(vec![
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(4, 1), 3)],
                    right_child: 3,
                },
                2,
            ),
            encode(
                IndexPage::Interior {
                    cells: vec![with_child(entry(4, 2), 2)],
                    right_child: 2,
                },
                3,
            ),
        ]);
        let err = first_key_from(&mut pager, 2, &[Value::Integer(0)], &[]).unwrap_err();
        assert!(err.to_string().contains("a cycle of pages"), "{err}");
    }
}
