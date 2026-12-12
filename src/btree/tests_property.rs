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
use super::index_free::free_index_tree;
use super::index_insert::insert_index_key;
use super::index_page::{IndexCell, IndexPage};
use super::insert::insert_row;
use super::page::{LeafCell, TablePage};
use super::table_free::free_table_tree;
use super::update::replace_payload;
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

/// A database with only page 1, an empty table leaf (and the root of a
/// table).
fn pager_with_root_one() -> Pager {
    let header = Header::new(SIZE as u32, 1);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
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
    // Page 1 is in the list when it is the root of the tree.
    if !used.contains(&1) {
        used.push(1);
    }
    used.sort_unstable();
    let want: Vec<u32> = (1..=pager.page_count()).collect();
    assert_eq!(used, want, "the pages: lost (missing) or used two times");
}

/// The pages of the table B-tree with the root page `root`, and of its
/// overflow chains. It checks the keys of the interior pages too: they rise
/// in a page, and the rows of a child are above the key before it and not
/// above its own key (a seek depends on this).
fn table_pages(pager: &mut Pager, root: u32) -> Vec<u32> {
    let mut used = Vec::new();
    // A page, and the rows below it: more than `low` and `high` at most.
    let mut pending = vec![(root, i128::from(i64::MIN) - 1, i128::from(i64::MAX))];
    while let Some((number, low, high)) = pending.pop() {
        used.push(number);
        let bytes = pager.read_page(number).unwrap();
        match TablePage::parse(&bytes, number, SIZE).unwrap() {
            TablePage::Leaf(cells) => {
                for cell in &cells {
                    let rowid = i128::from(cell.rowid);
                    assert!(
                        low < rowid && rowid <= high,
                        "page {number}: the row {rowid} is out of the keys ({low}, {high}]"
                    );
                }
                for cell in cells.iter().filter(|cell| cell.overflow != 0) {
                    let outside = cell.payload_size - cell.local.len();
                    take_chain(pager, cell.overflow, outside, &mut used, "table");
                }
            }
            TablePage::Interior { cells, right_child } => {
                let mut before = low;
                for cell in &cells {
                    let key = i128::from(cell.key).min(high);
                    assert!(
                        key > before,
                        "page {number}: the key {} does not rise",
                        cell.key
                    );
                    pending.push((cell.left_child, before, key));
                    before = key;
                }
                pending.push((right_child, before, high));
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

/// The table B-tree with the root page 2 has the rows of the model. A seek
/// finds each row.
fn assert_table(pager: &mut Pager, model: &BTreeMap<i64, Vec<u8>>, context: &str) {
    assert_table_seeks(pager, model, (2, 1), context);
}

/// The same for the tree of the page `root`, with a seek for each
/// `stride`-th row only (a big tree). `at` is the pair (root, stride).
fn assert_table_seeks(
    pager: &mut Pager,
    model: &BTreeMap<i64, Vec<u8>>,
    (root, stride): (u32, usize),
    context: &str,
) {
    let mut cursor = TableCursor::new(root);
    let mut got = Vec::new();
    while let Some(row) = cursor.next_row(pager).unwrap() {
        got.push(row);
    }
    let want: Vec<(i64, Vec<u8>)> = model.iter().map(|(k, v)| (*k, v.clone())).collect();
    assert!(got == want, "{context}: the scan gives other rows");
    for (rowid, payload) in model.iter().step_by(stride) {
        let mut cursor = TableCursor::new(root);
        cursor.seek(pager, *rowid).unwrap();
        let found = cursor.next_row(pager).unwrap();
        assert_eq!(
            found.as_ref(),
            Some(&(*rowid, payload.clone())),
            "{context}: seek {rowid}"
        );
    }
    let used = table_pages(pager, root);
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
    assert_eq!(table_pages(&mut pager, 2), [2], "seed {seed}");
}

#[test]
fn random_table_changes_keep_the_tree_and_the_pages_right() {
    for seed in seeds() {
        run_table_case(seed);
    }
}

/// Random rows get a new payload in place, or (when the new cell does not
/// fit in its leaf) go out and come in again, as `UPDATE` does.
fn run_replace_case(seed: u64) {
    let mut rng = Rng::new(seed);
    let mut pager = pager(true);
    let mut model: BTreeMap<i64, Vec<u8>> = BTreeMap::new();
    for step in 0..STEPS {
        let context = format!("replace seed {seed}, step {step}");
        if step < 150 || model.is_empty() || rng.below(10) == 0 {
            let rowid = rng.below(400) as i64 * 3 - 20;
            let payload = vec![rowid as u8; table_size(&mut rng)];
            if insert_row(&mut pager, 2, rowid, &payload).unwrap() {
                model.insert(rowid, payload);
            }
        } else {
            let rowids: Vec<i64> = model.keys().copied().collect();
            let rowid = rowids[rng.below(rowids.len())];
            let payload = vec![!(rowid as u8); table_size(&mut rng)];
            if !replace_payload(&mut pager, 2, rowid, &payload).unwrap() {
                assert!(delete_row(&mut pager, 2, rowid).unwrap(), "{context}");
                assert!(insert_row(&mut pager, 2, rowid, &payload).unwrap());
            }
            model.insert(rowid, payload);
            // A row that is not in the table is not changed.
            assert!(!replace_payload(&mut pager, 2, -1000, &[1]).unwrap());
        }
        assert_table(&mut pager, &model, &context);
        if step % 50 == 49 {
            pager.commit().unwrap();
            assert_table(&mut pager, &model, &context);
        }
    }
}

#[test]
fn random_replaced_payloads_keep_the_tree_and_the_pages_right() {
    for seed in seeds() {
        run_replace_case(seed);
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

/// The index B-tree with the root page 2 has the keys of the model. A seek
/// finds each key.
fn assert_index(pager: &mut Pager, model: &[Vec<Value>], context: &str) {
    assert_index_seeks(pager, model, 1, context);
}

/// The same, with a seek for each `stride`-th key only (a big tree).
fn assert_index_seeks(pager: &mut Pager, model: &[Vec<Value>], stride: usize, context: &str) {
    let mut cursor = IndexCursor::new(2);
    let mut got = Vec::new();
    while let Some((mut values, rowid)) = cursor.next_entry(pager).unwrap() {
        values.push(Value::Integer(rowid));
        got.push(values);
    }
    assert!(got == model, "{context}: the scan gives other keys");
    // A seek by the values of the index (not the rowid) stops at the first
    // entry with these values or more.
    for key in model.iter().step_by(stride) {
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

// ---------------------------------------------------------------------
// Deep trees and many free pages

/// The order in which the rows of a deep tree leave.
#[derive(Clone, Copy, Debug)]
enum Order {
    Random,
    FromLeft,
    FromRight,
}

/// The seeds of the deep cases, the order of each one, and the root page of
/// the deep table. Page 1 has the header of the file, so its tree has less
/// room: a root with one child that does not fit in it stays.
const DEEP_CASES: [(u64, Order, u32); 6] = [
    (11, Order::Random, 2),
    (12, Order::FromLeft, 2),
    (13, Order::FromRight, 2),
    (14, Order::Random, 1),
    (15, Order::FromLeft, 1),
    (16, Order::FromRight, 1),
];

/// The rows or keys that a deep case puts in the tree first.
const BULK: usize = 3000;

/// The number of steps of the churn of a deep index.
const CHURN: usize = 1500;

/// The tree is checked fully after each `CHECK_EVERY` steps of a deep case,
/// and a seek runs for each `SEEK_STRIDE`-th row.
const CHECK_EVERY: usize = 500;
const SEEK_STRIDE: usize = 37;

/// The seeds of the deep cases: the one of `RSQLITE_PROPERTY_SEED` (with the
/// random order), or the fixed list.
fn deep_cases() -> Vec<(u64, Order, u32)> {
    deep_cases_from(std::env::var("RSQLITE_PROPERTY_SEED").ok().as_deref())
}

fn deep_cases_from(variable: Option<&str>) -> Vec<(u64, Order, u32)> {
    match variable {
        Some(text) => vec![(
            text.parse().expect("the seed is a number"),
            Order::Random,
            2,
        )],
        None => DEEP_CASES.to_vec(),
    }
}

#[test]
fn the_variable_picks_one_deep_case() {
    assert_eq!(deep_cases_from(Some("5")).len(), 1);
    assert_eq!(deep_cases_from(Some("5"))[0].0, 5);
    assert_eq!(deep_cases_from(None).len(), DEEP_CASES.len());
}

/// The keys in the order in which they leave the tree.
fn leaving<T>(mut keys: Vec<T>, order: Order, rng: &mut Rng) -> Vec<T> {
    match order {
        Order::FromLeft => {}
        Order::FromRight => keys.reverse(),
        Order::Random => {
            for i in (1..keys.len()).rev() {
                keys.swap(i, rng.below(i + 1));
            }
        }
    }
    keys
}

/// The number of levels of the tree: the pages on the way down through the
/// last child (an interior page, then its last child, down to a leaf).
fn depth_of(pager: &mut Pager, index: bool, root: u32) -> usize {
    let mut number = root;
    let mut levels = 1;
    loop {
        let bytes = pager.read_page(number).unwrap();
        let next = if index {
            match IndexPage::parse(&bytes, number, SIZE).unwrap() {
                IndexPage::Leaf(_) => return levels,
                IndexPage::Interior { right_child, .. } => right_child,
            }
        } else {
            match TablePage::parse(&bytes, number, SIZE).unwrap() {
                TablePage::Leaf(_) => return levels,
                TablePage::Interior { right_child, .. } => right_child,
            }
        };
        number = next;
        levels += 1;
    }
}

/// The number of trunk pages in the free list.
fn trunk_pages(pager: &mut Pager) -> usize {
    let mut trunk = pager.header().first_freelist_trunk;
    let mut count = 0;
    while trunk != 0 {
        assert!(count <= 10_000, "the free list has a loop");
        count += 1;
        trunk = field(&pager.read_page(trunk).unwrap(), 0);
    }
    count
}

/// Take all free pages again. Together with page 1 and `kept` (the pages
/// of the trees that stay), they are all pages of the database, each one
/// time, and the file does not grow.
fn take_all_free_pages(pager: &mut Pager, mut kept: Vec<u32>, context: &str) {
    let pages = pager.page_count();
    let mut taken = Vec::new();
    while pager.header().first_freelist_trunk != 0 {
        taken.push(pager.allocate_page().unwrap());
    }
    assert_eq!(pager.header().freelist_pages, 0, "{context}");
    assert_eq!(pager.page_count(), pages, "{context}: the file grew");
    kept.append(&mut taken);
    if !kept.contains(&1) {
        kept.push(1);
    }
    kept.sort_unstable();
    let want: Vec<u32> = (1..=pages).collect();
    assert_eq!(kept, want, "{context}: the pages taken");
}

/// A payload size of a row of a deep table: small, and sometimes one that
/// needs overflow pages (they are free pages when the row leaves).
fn deep_table_size(rng: &mut Rng) -> usize {
    if rng.below(40) == 0 {
        700
    } else {
        rng.below(24)
    }
}

fn run_deep_table_case(seed: u64, order: Order, root: u32) {
    let mut rng = Rng::new(seed);
    let mut pager = if root == 1 {
        pager_with_root_one()
    } else {
        pager(true)
    };
    let mut model: BTreeMap<i64, Vec<u8>> = BTreeMap::new();
    let context = |what: &str, step: usize| {
        format!("deep table seed {seed} {order:?} root {root}, {what} {step}")
    };
    let (mut deepest, mut trunks) = (1, 0);
    let put = |pager: &mut Pager, model: &mut BTreeMap<i64, Vec<u8>>, rng: &mut Rng, step| {
        // Rowids in order (seeds of odd number) or at random.
        let rowid = if seed % 2 == 1 {
            step as i64 * 3 + rng.below(3) as i64
        } else {
            rng.below(40_000) as i64
        };
        let payload = vec![rowid as u8; deep_table_size(rng)];
        let new = insert_row(pager, root, rowid, &payload).unwrap();
        assert_eq!(new, !model.contains_key(&rowid), "insert {rowid}");
        if new {
            model.insert(rowid, payload);
        }
    };
    for step in 0..BULK {
        put(&mut pager, &mut model, &mut rng, step);
        if step % CHECK_EVERY == CHECK_EVERY - 1 {
            deepest = deepest.max(depth_of(&mut pager, false, root));
            assert_table_seeks(
                &mut pager,
                &model,
                (root, SEEK_STRIDE),
                &context("insert", step),
            );
        }
    }
    deepest = deepest.max(depth_of(&mut pager, false, root));
    assert!(deepest >= 3, "{}: {deepest} levels", context("bulk", BULK));
    // Most rows leave, in the order of the case.
    let gone = leaving(model.keys().copied().collect(), order, &mut rng);
    let keep = 40;
    for (step, rowid) in gone[..gone.len() - keep].iter().enumerate() {
        let what = context("delete", step);
        assert!(delete_row(&mut pager, root, *rowid).unwrap(), "{what}");
        model.remove(rowid);
        if step % CHECK_EVERY == CHECK_EVERY - 1 {
            trunks = trunks.max(trunk_pages(&mut pager));
            assert_table_seeks(&mut pager, &model, (root, SEEK_STRIDE), &what);
        }
    }
    trunks = trunks.max(trunk_pages(&mut pager));
    assert!(trunks >= 2, "{}: {trunks} trunk pages", context("end", 0));
    assert_table_seeks(
        &mut pager,
        &model,
        (root, 1),
        &context("after the deletes", 0),
    );
    // The free pages come back: rows are put in again.
    for step in 0..BULK / 2 {
        put(&mut pager, &mut model, &mut rng, BULK + step);
    }
    assert_table_seeks(
        &mut pager,
        &model,
        (root, SEEK_STRIDE),
        &context("insert again", 0),
    );
    pager.commit().unwrap();
    assert_table_seeks(
        &mut pager,
        &model,
        (root, SEEK_STRIDE),
        &context("commit", 0),
    );
    if root == 1 {
        // Page 1 is never a free page: the last rows leave, and the tree is
        // the page 1.
        for rowid in model.keys().copied().collect::<Vec<i64>>() {
            assert!(delete_row(&mut pager, root, rowid).unwrap());
        }
        assert_eq!(table_pages(&mut pager, 1), [1], "{}", context("end", 1));
        assert_each_page_once(&mut pager, vec![1]);
    } else {
        // The whole tree is freed (`DROP TABLE`).
        free_table_tree(&mut pager, root).unwrap();
        assert_each_page_once(&mut pager, Vec::new());
    }
    assert!(trunk_pages(&mut pager) >= 2, "{}", context("free tree", 0));
    take_all_free_pages(&mut pager, Vec::new(), &context("take pages", 0));
}

#[test]
fn deep_table_trees_keep_the_tree_and_the_pages_right() {
    for (seed, order, root) in deep_cases() {
        run_deep_table_case(seed, order, root);
    }
}

/// A key of a deep index. The rowid makes it unique. The sizes depend on
/// `mode` (the seed modulo 3):
/// - 0: small keys with one letter, and one in 40 that needs overflow pages;
/// - 1: keys of random letters: small ones and ones near the limit of a page;
/// - 2: keys of random letters, of all sizes up to the limit of a page.
///
/// The size of a key with random letters has no relation to its place in the
/// order. A key of an interior page is replaced by the last key on its left
/// when it leaves, and the new key can be longer: then the page can split.
fn deep_index_key(rng: &mut Rng, mode: u64) -> Vec<Value> {
    let letter = char::from(b'a' + rng.below(3) as u8);
    let rowid = Value::Integer(rng.below(1_000_000) as i64);
    let text = match mode {
        0 => {
            let length = if rng.below(40) == 0 {
                700
            } else {
                4 + rng.below(30)
            };
            letter.to_string().repeat(length)
        }
        _ => {
            let length = if mode == 2 {
                3 + rng.below(98)
            } else if rng.below(2) == 0 {
                3 + rng.below(10)
            } else {
                80 + rng.below(21)
            };
            (0..length)
                .map(|_| char::from(b'a' + rng.below(3) as u8))
                .collect()
        }
    };
    vec![Value::Text(text), rowid]
}

fn run_deep_index_case(seed: u64, order: Order) {
    let mut rng = Rng::new(seed);
    let mut pager = pager(false);
    let mode = seed % 3;
    let mut model: Vec<Vec<Value>> = Vec::new();
    let context =
        |what: &str, step: usize| format!("deep index seed {seed} {order:?}, {what} {step}");
    let (mut deepest, mut trunks) = (1, 0);
    let put = |pager: &mut Pager, model: &mut Vec<Vec<Value>>, rng: &mut Rng| {
        let key = deep_index_key(rng, mode);
        let new = insert_index_key(pager, 2, &key).unwrap();
        let at = model.partition_point(|k| compare_keys(k, &key) == Ordering::Less);
        let absent = model
            .get(at)
            .is_none_or(|k| compare_keys(k, &key) != Ordering::Equal);
        assert_eq!(new, absent, "insert {key:?}");
        if new {
            model.insert(at, key);
        }
    };
    for step in 0..BULK {
        put(&mut pager, &mut model, &mut rng);
        if step % CHECK_EVERY == CHECK_EVERY - 1 {
            deepest = deepest.max(depth_of(&mut pager, true, 2));
            assert_index_seeks(&mut pager, &model, SEEK_STRIDE, &context("insert", step));
        }
    }
    deepest = deepest.max(depth_of(&mut pager, true, 2));
    assert!(deepest >= 3, "{}: {deepest} levels", context("bulk", BULK));
    // A key leaves and a new key comes, so the pages stay full. A key that
    // leaves from an interior page is replaced by the last key on its left:
    // when this key is longer, the interior page can split.
    for step in 0..CHURN {
        let key = model.remove(rng.below(model.len()));
        let what = context("churn", step);
        assert!(delete_index_key(&mut pager, 2, &key).unwrap(), "{what}");
        put(&mut pager, &mut model, &mut rng);
        if step % CHECK_EVERY == CHECK_EVERY - 1 {
            assert_index_seeks(&mut pager, &model, SEEK_STRIDE, &what);
        }
    }
    let gone = leaving(model.clone(), order, &mut rng);
    let keep = 40;
    for (step, key) in gone[..gone.len() - keep].iter().enumerate() {
        let what = context("delete", step);
        assert!(delete_index_key(&mut pager, 2, key).unwrap(), "{what}");
        let at = model
            .iter()
            .position(|k| compare_keys(k, key) == Ordering::Equal)
            .unwrap();
        model.remove(at);
        if step % CHECK_EVERY == CHECK_EVERY - 1 {
            trunks = trunks.max(trunk_pages(&mut pager));
            assert_index_seeks(&mut pager, &model, SEEK_STRIDE, &what);
        }
    }
    trunks = trunks.max(trunk_pages(&mut pager));
    assert!(trunks >= 2, "{}: {trunks} trunk pages", context("end", 0));
    assert_index(&mut pager, &model, &context("after the deletes", 0));
    for _ in 0..BULK / 2 {
        put(&mut pager, &mut model, &mut rng);
    }
    assert_index_seeks(&mut pager, &model, SEEK_STRIDE, &context("insert again", 0));
    pager.commit().unwrap();
    assert_index_seeks(&mut pager, &model, SEEK_STRIDE, &context("commit", 0));
    // The whole tree is freed (`DROP INDEX`), and all free pages are taken.
    free_index_tree(&mut pager, 2).unwrap();
    assert_each_page_once(&mut pager, Vec::new());
    assert!(trunk_pages(&mut pager) >= 2, "{}", context("free tree", 0));
    take_all_free_pages(&mut pager, Vec::new(), &context("take pages", 0));
}

#[test]
fn deep_index_trees_keep_the_tree_and_the_pages_right() {
    for (seed, order, _) in deep_cases() {
        run_deep_index_case(seed, order);
    }
}
