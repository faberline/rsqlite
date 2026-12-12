//! Random changes to a table B-tree and to an index B-tree on a pager in
//! memory with pages of 512 bytes, compared with a model in memory.
//!
//! After each step: a scan gives the model in order, a seek finds each key,
//! each page is used one time (tree, overflow chain or free list), and the
//! pages together are all pages of the database. A failure names the seed
//! and the step. `RSQLITE_PROPERTY_SEED=<seed>` runs one case again.

use super::delete::delete_row;
use super::index_cursor::{compare_index_keys, IndexCursor};
use super::index_delete::delete_index_key;
use super::index_insert::insert_index_key;
use super::index_page::{IndexCell, IndexPage};
use super::insert::insert_row;
use super::page::{LeafCell, TablePage};
use super::TableCursor;
use crate::format::{encode_record, Header};
use crate::storage::{MemStorage, Pager};
use crate::value::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;

const SIZE: usize = 512;

/// The seeds of `cargo test`.
const SEEDS: [u64; 4] = [1, 2, 3, 4];

/// The number of steps of one case.
const STEPS: usize = 400;

/// A generator of numbers (xorshift64).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        // A seed of 0 would stay 0, and near seeds would give near numbers.
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        rng.next();
        rng
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// The seeds to run: the one of `RSQLITE_PROPERTY_SEED`, or the fixed list.
fn seeds() -> Vec<u64> {
    seeds_from(std::env::var("RSQLITE_PROPERTY_SEED").ok().as_deref())
}

fn seeds_from(variable: Option<&str>) -> Vec<u64> {
    match variable {
        Some(text) => vec![text.parse().expect("the seed is a number")],
        None => SEEDS.to_vec(),
    }
}

#[test]
fn the_variable_picks_one_seed() {
    assert_eq!(seeds_from(Some("77")), [77]);
    assert_eq!(seeds_from(None), SEEDS);
}

#[test]
#[should_panic(expected = "is not a leaf")]
fn a_table_page_that_is_not_a_leaf_is_refused() {
    let mut pager = pager(true);
    // Fill the table so that the root page 2 is an interior page.
    for rowid in 0..200 {
        insert_row(&mut pager, 2, rowid, &[1; 100]).unwrap();
    }
    table_leaf(&mut pager, 2);
}

#[test]
#[should_panic(expected = "is not a leaf")]
fn an_index_page_that_is_not_a_leaf_is_refused() {
    let mut pager = pager(false);
    for rowid in 0..200 {
        let key = vec![Value::Text("k".repeat(40)), Value::Integer(rowid)];
        insert_index_key(&mut pager, 2, &key).unwrap();
    }
    index_leaf(&mut pager, 2);
}

/// A database with an empty page 1 and the empty root page 2: a table leaf
/// when `table_root` is true, an index leaf if not.
fn pager(table_root: bool) -> Pager {
    let header = Header::new(SIZE as u32, 2);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    if table_root {
        bytes.extend(TablePage::Leaf(Vec::new()).encode(2, SIZE, SIZE).unwrap());
    } else {
        bytes.extend(IndexPage::Leaf(Vec::new()).encode(2, SIZE, SIZE).unwrap());
    }
    Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
}

fn field(page: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([page[at], page[at + 1], page[at + 2], page[at + 3]])
}

/// The pages of the overflow chain that starts at `first`, in the list
/// `used`. The chain must have the number of pages that the part of the
/// payload outside the leaf needs.
fn take_chain(pager: &mut Pager, first: u32, outside: usize, used: &mut Vec<u32>, what: &str) {
    let mut next = first;
    let mut bytes = 0;
    while next != 0 {
        assert!(
            used.len() <= 10_000,
            "{what}: the overflow chain has a loop"
        );
        used.push(next);
        let page = pager.read_page(next).unwrap();
        next = field(&page, 0);
        bytes += SIZE - 4;
    }
    // The last page can be partly empty: the chain is not longer than the
    // payload needs, and it is not shorter.
    assert!(
        bytes >= outside && bytes < outside + SIZE - 4,
        "{what}: a chain of {bytes} bytes for {outside} bytes"
    );
}

/// The pages of the free list: trunk pages and leaf pages. The count in the
/// header must be right.
fn take_free_list(pager: &mut Pager, used: &mut Vec<u32>) {
    let mut trunk = pager.header().first_freelist_trunk;
    let mut free = 0u32;
    while trunk != 0 {
        assert!(used.len() <= 10_000, "the free list has a loop");
        used.push(trunk);
        free += 1;
        let page = pager.read_page(trunk).unwrap();
        let count = field(&page, 4) as usize;
        for i in 0..count {
            used.push(field(&page, 8 + 4 * i));
            free += 1;
        }
        trunk = field(&page, 0);
    }
    assert_eq!(free, pager.header().freelist_pages, "the free page count");
}

/// Each page of the database is used exactly one time.
fn assert_each_page_once(pager: &mut Pager, mut used: Vec<u32>) {
    take_free_list(pager, &mut used);
    used.push(1);
    used.sort_unstable();
    let want: Vec<u32> = (1..=pager.page_count()).collect();
    assert_eq!(used, want, "the pages: lost (missing) or used two times");
}

/// The pages of the table B-tree with the root page 2, and of its overflow
/// chains.
fn table_pages(pager: &mut Pager) -> Vec<u32> {
    let mut used = Vec::new();
    let mut pending = vec![2];
    while let Some(number) = pending.pop() {
        used.push(number);
        let bytes = pager.read_page(number).unwrap();
        match TablePage::parse(&bytes, number, SIZE).unwrap() {
            TablePage::Leaf(cells) => {
                for cell in cells.iter().filter(|cell| cell.overflow != 0) {
                    let outside = cell.payload_size - cell.local.len();
                    take_chain(pager, cell.overflow, outside, &mut used, "table");
                }
            }
            TablePage::Interior { cells, right_child } => {
                pending.push(right_child);
                pending.extend(cells.iter().map(|cell| cell.left_child));
            }
        }
    }
    used
}

/// The place of a leaf page and its neighbours, for the rule of the delete:
/// a leaf page that lost a row and is still small (less than a third of the
/// bytes) has no neighbour under its parent with which it fits in one page.
/// A delete that skips a merge breaks the rule. The rule holds only when the
/// delete freed and allocated no page, and it holds only for the leaf of the
/// delete: a leaf that is small after an insert (a split at the end of a
/// table) is not merged, and a delete that merged pages leaves a merged page
/// that the rule does not cover.
struct Spot {
    leaf: u32,
    /// The children of the parent, and the position of the leaf among them.
    children: Vec<u32>,
    at: usize,
    /// The cells of the parent that are the separators (an index only).
    separators: Vec<IndexCell>,
    /// A parent with two children keeps both, unless it is the root.
    parent_is_root: bool,
}

/// The spot of the leaf that holds the row `rowid`, or `None` when the root
/// is the leaf.
fn table_spot(pager: &mut Pager, rowid: i64) -> Option<Spot> {
    let mut number = 2;
    let mut spot = None;
    loop {
        let bytes = pager.read_page(number).unwrap();
        match TablePage::parse(&bytes, number, SIZE).unwrap() {
            TablePage::Leaf(_) => {
                return spot.map(|spot: Spot| Spot {
                    leaf: number,
                    ..spot
                })
            }
            TablePage::Interior { cells, right_child } => {
                let at = cells.partition_point(|cell| cell.key < rowid);
                let mut children: Vec<u32> = cells.iter().map(|cell| cell.left_child).collect();
                children.push(right_child);
                number = children[at];
                spot = Some(Spot {
                    leaf: 0,
                    parent_is_root: spot.is_none(),
                    children,
                    at,
                    separators: Vec::new(),
                });
            }
        }
    }
}

/// The spot of the leaf that holds `key`, or `None` when the root is the
/// leaf, or the key is in an interior page (the delete takes another entry
/// from a leaf then).
fn index_spot(pager: &mut Pager, key: &[Value]) -> Option<Spot> {
    let mut number = 2;
    let mut spot = None;
    loop {
        let bytes = pager.read_page(number).unwrap();
        match IndexPage::parse(&bytes, number, SIZE).unwrap() {
            IndexPage::Leaf(cells) => {
                let found = cells.iter().any(|cell| entry_equals(pager, cell, key));
                return spot.filter(|_| found).map(|spot: Spot| Spot {
                    leaf: number,
                    ..spot
                });
            }
            IndexPage::Interior { cells, right_child } => {
                let mut at = cells.len();
                for (i, cell) in cells.iter().enumerate() {
                    if entry_equals(pager, cell, key) {
                        return None;
                    }
                    if compare_keys(&read_entry(pager, cell), key) == Ordering::Greater {
                        at = i;
                        break;
                    }
                }
                let mut children: Vec<u32> = cells.iter().map(|cell| cell.left_child).collect();
                children.push(right_child);
                number = children[at];
                spot = Some(Spot {
                    leaf: 0,
                    parent_is_root: spot.is_none(),
                    children,
                    at,
                    separators: cells,
                });
            }
        }
    }
}

/// The values of an index cell, with the rowid last.
fn read_entry(pager: &mut Pager, cell: &IndexCell) -> Vec<Value> {
    super::index_insert::entry_values(pager, cell).unwrap()
}

fn entry_equals(pager: &mut Pager, cell: &IndexCell, key: &[Value]) -> bool {
    compare_keys(&read_entry(pager, cell), key) == Ordering::Equal
}

/// The cells of a table leaf page. The page must be a leaf.
fn table_leaf(pager: &mut Pager, number: u32) -> Vec<LeafCell> {
    let bytes = pager.read_page(number).unwrap();
    match TablePage::parse(&bytes, number, SIZE).unwrap() {
        TablePage::Leaf(cells) => cells,
        TablePage::Interior { .. } => panic!("page {number} is not a leaf"),
    }
}

/// The cells of an index leaf page. The page must be a leaf.
fn index_leaf(pager: &mut Pager, number: u32) -> Vec<IndexCell> {
    let bytes = pager.read_page(number).unwrap();
    match IndexPage::parse(&bytes, number, SIZE).unwrap() {
        IndexPage::Leaf(cells) => cells,
        IndexPage::Interior { .. } => panic!("page {number} is not a leaf"),
    }
}

/// Check the rule for the leaf of `spot`, after the delete.
fn assert_leaf_merged(pager: &mut Pager, spot: &Spot, index: bool, context: &str) {
    let neighbours = [spot.at.checked_sub(1), Some(spot.at + 1)];
    let (own_size, own_table, own_index) = if index {
        let cells = index_leaf(pager, spot.leaf);
        (
            IndexPage::Leaf(cells.clone()).encoded_size(),
            Vec::new(),
            cells,
        )
    } else {
        let cells = table_leaf(pager, spot.leaf);
        (
            TablePage::Leaf(cells.clone()).encoded_size(),
            cells,
            Vec::new(),
        )
    };
    if own_size >= SIZE / 3 || (!index && !spot.parent_is_root && spot.children.len() < 3) {
        return;
    }
    for other in neighbours.into_iter().flatten() {
        let Some(number) = spot.children.get(other).copied() else {
            continue;
        };
        let before = other < spot.at;
        let fits = if index {
            let cells = index_leaf(pager, number);
            let separator = IndexCell {
                left_child: 0,
                ..spot.separators[if before { other } else { spot.at }].clone()
            };
            let both = if before {
                [cells, vec![separator], own_index.clone()].concat()
            } else {
                [own_index.clone(), vec![separator], cells].concat()
            };
            IndexPage::Leaf(both).encode(1, SIZE, SIZE).is_some()
        } else {
            let cells = table_leaf(pager, number);
            let both = if before {
                [cells, own_table.clone()].concat()
            } else {
                [own_table.clone(), cells].concat()
            };
            TablePage::Leaf(both).encode(1, SIZE, SIZE).is_some()
        };
        assert!(
            !fits,
            "{context}: the leaf pages {} and {number} can be merged",
            spot.leaf
        );
    }
}

/// The pages that a change allocates or frees change these numbers.
fn page_numbers(pager: &Pager) -> (u32, u32) {
    (pager.page_count(), pager.header().freelist_pages)
}

/// The same for the index B-tree with the root page 2.
fn index_pages(pager: &mut Pager) -> Vec<u32> {
    let mut used = Vec::new();
    let mut pending = vec![2];
    while let Some(number) = pending.pop() {
        used.push(number);
        let bytes = pager.read_page(number).unwrap();
        let (cells, right_child): (Vec<IndexCell>, Option<u32>) =
            match IndexPage::parse(&bytes, number, SIZE).unwrap() {
                IndexPage::Leaf(cells) => (cells, None),
                IndexPage::Interior { cells, right_child } => (cells, Some(right_child)),
            };
        for cell in &cells {
            if cell.overflow != 0 {
                let outside = cell.payload_size - cell.local.len();
                take_chain(pager, cell.overflow, outside, &mut used, "index");
            }
            if cell.left_child != 0 {
                pending.push(cell.left_child);
            }
        }
        pending.extend(right_child);
    }
    used
}

/// A payload size of a table row. The sizes are around the limit of the
/// leaf page (477 bytes with pages of 512 bytes) and around one and two
/// overflow pages.
fn table_size(rng: &mut Rng) -> usize {
    const SIZES: [usize; 12] = [0, 1, 20, 100, 300, 476, 477, 478, 508, 509, 700, 1500];
    SIZES[rng.below(SIZES.len())]
}

/// The table B-tree with the root page 2 has the rows of the model.
fn assert_table(pager: &mut Pager, model: &BTreeMap<i64, Vec<u8>>, context: &str) {
    let mut cursor = TableCursor::new(2);
    let mut got = Vec::new();
    while let Some(row) = cursor.next_row(pager).unwrap() {
        got.push(row);
    }
    let want: Vec<(i64, Vec<u8>)> = model.iter().map(|(k, v)| (*k, v.clone())).collect();
    assert!(got == want, "{context}: the scan gives other rows");
    for (rowid, payload) in model {
        let mut cursor = TableCursor::new(2);
        cursor.seek(pager, *rowid).unwrap();
        let found = cursor.next_row(pager).unwrap();
        assert_eq!(
            found.as_ref(),
            Some(&(*rowid, payload.clone())),
            "{context}: seek {rowid}"
        );
    }
    let used = table_pages(pager);
    assert_each_page_once(pager, used);
}

fn run_table_case(seed: u64) {
    let mut rng = Rng::new(seed);
    let mut pager = pager(true);
    let mut model: BTreeMap<i64, Vec<u8>> = BTreeMap::new();
    for step in 0..STEPS {
        let context = format!("table seed {seed}, step {step}");
        // The number of rows grows in the first part of each 250 steps and
        // falls in the second part, so the tree gets deep and shallow.
        let growing = step % 250 < 160;
        let delete = rng.below(100) < if growing { 25 } else { 75 };
        // Dense rowids make full pages; sparse rowids and the two ends of
        // the range make other shapes.
        let rowid = match rng.below(10) {
            0 => i64::MIN + rng.below(3) as i64,
            1 => i64::MAX - rng.below(3) as i64,
            2 | 3 => (rng.below(40) as i64) * 1_000_003,
            _ => rng.below(300) as i64 - 5,
        };
        let known = || model.keys().copied().collect::<Vec<i64>>();
        if delete {
            let rowid = if rng.below(4) != 0 && !model.is_empty() {
                known()[rng.below(model.len())]
            } else {
                rowid
            };
            let spot = table_spot(&mut pager, rowid);
            let numbers = page_numbers(&pager);
            let got = delete_row(&mut pager, 2, rowid).unwrap();
            if let Some(spot) = spot.filter(|_| got && numbers == page_numbers(&pager)) {
                assert_leaf_merged(&mut pager, &spot, false, &context);
            }
            assert_eq!(
                got,
                model.remove(&rowid).is_some(),
                "{context}: delete {rowid}"
            );
        } else {
            let payload = vec![rowid as u8; table_size(&mut rng)];
            let got = insert_row(&mut pager, 2, rowid, &payload).unwrap();
            let new = !model.contains_key(&rowid);
            assert_eq!(got, new, "{context}: insert {rowid}");
            if new {
                model.insert(rowid, payload);
            }
        }
        assert_table(&mut pager, &model, &context);
        if step % 50 == 49 {
            pager.commit().unwrap();
            assert_table(&mut pager, &model, &context);
        }
    }
    // Remove all rows: only the root page stays in the tree.
    for rowid in model.keys().copied().collect::<Vec<i64>>() {
        assert!(delete_row(&mut pager, 2, rowid).unwrap(), "seed {seed}");
    }
    model.clear();
    assert_table(
        &mut pager,
        &model,
        &format!("table seed {seed}, at the end"),
    );
    assert_eq!(table_pages(&mut pager), [2], "seed {seed}");
}

#[test]
fn random_table_changes_keep_the_tree_and_the_pages_right() {
    for seed in seeds() {
        run_table_case(seed);
    }
}

/// The order of the tree: the values, then a shorter key first.
fn compare_keys(stored: &[Value], key: &[Value]) -> Ordering {
    compare_index_keys(stored, key, &[]).then(stored.len().cmp(&key.len()))
}

/// A key: a value and the rowid. The text sizes are around the limit of an
/// index page (102 bytes with pages of 512 bytes) and around overflow pages.
fn index_key(rng: &mut Rng) -> Vec<Value> {
    const SIZES: [usize; 10] = [0, 3, 40, 96, 97, 98, 99, 330, 600, 1100];
    let rowid = Value::Integer(rng.below(120) as i64);
    let value = match rng.below(5) {
        0 => Value::Null,
        1 => Value::Integer(rng.below(30) as i64 - 10),
        2 => Value::Real(rng.below(30) as f64 / 4.0),
        _ => {
            // The text is made of one letter, so keys with equal values are
            // common: the rowid decides.
            let letter = char::from(b'a' + rng.below(3) as u8);
            Value::Text(letter.to_string().repeat(SIZES[rng.below(SIZES.len())]))
        }
    };
    vec![value, rowid]
}

/// The index B-tree with the root page 2 has the keys of the model.
fn assert_index(pager: &mut Pager, model: &[Vec<Value>], context: &str) {
    let mut cursor = IndexCursor::new(2);
    let mut got = Vec::new();
    while let Some((mut values, rowid)) = cursor.next_entry(pager).unwrap() {
        values.push(Value::Integer(rowid));
        got.push(values);
    }
    assert!(got == model, "{context}: the scan gives other keys");
    // A seek by the values of the index (not the rowid) stops at the first
    // entry with these values or more.
    for key in model {
        let probe = &key[..key.len() - 1];
        let first = model
            .iter()
            .find(|k| compare_index_keys(&k[..k.len() - 1], probe, &[]) != Ordering::Less);
        let mut cursor = IndexCursor::new(2);
        cursor.seek(pager, probe, &[]).unwrap();
        let (mut values, rowid) = cursor.next_entry(pager).unwrap().expect("a key is found");
        values.push(Value::Integer(rowid));
        assert!(Some(&values) == first, "{context}: seek {key:?}");
    }
    let used = index_pages(pager);
    assert_each_page_once(pager, used);
}

fn run_index_case(seed: u64) {
    let mut rng = Rng::new(seed);
    let mut pager = pager(false);
    let mut model: Vec<Vec<Value>> = Vec::new();
    for step in 0..STEPS {
        let context = format!("index seed {seed}, step {step}");
        let growing = step % 250 < 160;
        let delete = rng.below(100) < if growing { 25 } else { 75 };
        if delete {
            let key = if rng.below(4) != 0 && !model.is_empty() {
                model[rng.below(model.len())].clone()
            } else {
                index_key(&mut rng)
            };
            let spot = index_spot(&mut pager, &key);
            let numbers = page_numbers(&pager);
            let got = delete_index_key(&mut pager, 2, &key).unwrap();
            if let Some(spot) = spot.filter(|_| got && numbers == page_numbers(&pager)) {
                assert_leaf_merged(&mut pager, &spot, true, &context);
            }
            let at = model
                .iter()
                .position(|k| compare_keys(k, &key) == Ordering::Equal);
            assert_eq!(got, at.is_some(), "{context}: delete {key:?}");
            if let Some(at) = at {
                model.remove(at);
            }
        } else {
            let key = index_key(&mut rng);
            let got = insert_index_key(&mut pager, 2, &key).unwrap();
            let at = model.partition_point(|k| compare_keys(k, &key) == Ordering::Less);
            let new = model
                .get(at)
                .is_none_or(|k| compare_keys(k, &key) != Ordering::Equal);
            assert_eq!(got, new, "{context}: insert {key:?}");
            if new {
                model.insert(at, key);
            }
        }
        assert_index(&mut pager, &model, &context);
        if step % 50 == 49 {
            pager.commit().unwrap();
            assert_index(&mut pager, &model, &context);
        }
    }
    for key in std::mem::take(&mut model) {
        assert!(
            delete_index_key(&mut pager, 2, &key).unwrap(),
            "seed {seed}"
        );
    }
    assert_index(
        &mut pager,
        &model,
        &format!("index seed {seed}, at the end"),
    );
    assert_eq!(index_pages(&mut pager), [2], "seed {seed}");
}

#[test]
fn random_index_changes_keep_the_tree_and_the_pages_right() {
    for seed in seeds() {
        run_index_case(seed);
    }
}

/// The sizes of `index_key` reach both sides of the limit of an index page:
/// one byte below, equal and one byte over the limit.
#[test]
fn the_key_sizes_reach_the_limit_of_an_index_page() {
    let max_local = (SIZE - 12) * 64 / 255 - 23;
    let mut rng = Rng::new(7);
    let sizes: std::collections::BTreeSet<usize> = (0..3000)
        .map(|_| encode_record(&index_key(&mut rng)).len())
        .collect();
    for size in [max_local - 1, max_local, max_local + 1] {
        assert!(sizes.contains(&size), "no key of {size} bytes");
    }
}
