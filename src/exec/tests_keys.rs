//! Tests of the search for a conflict in a `UNIQUE` index.

use std::path::PathBuf;

use crate::btree::insert_index_key;
use crate::db::Database;
use crate::error::Error;
use crate::schema::read_schema;
use crate::storage::Pager;
use crate::value::Value;

use super::keys::{find_unique_conflicts, insert_keys};
use super::table::Table;

/// A database file that a test removes at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let path =
            std::env::temp_dir().join(format!("rsqlite-keys-{}-{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("db-journal"));
    }
}

/// A file with the table `t(a UNIQUE, b)` that has 1,000 rows: `a` is the
/// row number and `b` is a text, so the index has many pages.
fn setup(scratch: &Scratch) {
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a UNIQUE, b)").unwrap();
    let rows: Vec<String> = (1..=1000).map(|i| format!("({i}, 'row {i}')")).collect();
    db.query(&format!("INSERT INTO t VALUES {}", rows.join(",")))
        .unwrap();
}

fn row(a: Value) -> Vec<Value> {
    vec![a, Value::Text("new".to_string())]
}

/// The rowids of the conflicts that `find_unique_conflicts` gives.
fn conflicts(pager: &mut Pager, table: &Table, a: i64, except: Option<i64>) -> Vec<i64> {
    let found = find_unique_conflicts(pager, table, &row(Value::Integer(a)), except);
    found.unwrap().iter().map(|conflict| conflict.0).collect()
}

#[test]
fn an_unchecked_insert_searches_the_index() {
    let scratch = Scratch::new("unchecked");
    setup(&scratch);
    let mut pager = Pager::open(&scratch.0).unwrap();
    pager.begin().unwrap();
    let table = Table::find(&read_schema(&mut pager).unwrap(), "t").unwrap();

    // The value 500 is in the index: the integer 500 and the real 500.0 are equal.
    for a in [Value::Integer(500), Value::Real(500.0)] {
        let error = insert_keys(&mut pager, &table, &row(a), 5000, false).unwrap_err();
        assert_eq!(error.to_string(), "UNIQUE constraint failed: t.a");
    }
    // A text is not equal to a number. A NULL is never equal to a value.
    for (a, rowid) in [
        (Value::Integer(1001), 5001),
        (Value::Text("500".into()), 5002),
        (Value::Null, 5003),
        (Value::Null, 5004),
    ] {
        insert_keys(&mut pager, &table, &row(a), rowid, false).unwrap();
    }
    // A caller that checked already adds the key without a search.
    insert_keys(&mut pager, &table, &row(Value::Integer(500)), 5005, true).unwrap();
    assert_eq!(conflicts(&mut pager, &table, 500, Some(500)), [5005]);
}

#[test]
fn the_conflicts_come_in_index_order_and_skip_the_changed_row() {
    let scratch = Scratch::new("order");
    setup(&scratch);
    let mut pager = Pager::open(&scratch.0).unwrap();
    pager.begin().unwrap();
    let table = Table::find(&read_schema(&mut pager).unwrap(), "t").unwrap();
    let root = table.indexes[0].root_page;
    // Two more entries of one value, as a damaged index has them.
    for rowid in [9000, 8000] {
        let key = [Value::Integer(7), Value::Integer(rowid)];
        assert!(insert_index_key(&mut pager, root, &key).unwrap());
    }
    assert_eq!(conflicts(&mut pager, &table, 7, None), [7, 8000, 9000]);
    assert_eq!(conflicts(&mut pager, &table, 7, Some(8000)), [7, 9000]);
}

#[test]
fn an_entry_with_another_number_of_values_is_corrupt() {
    let scratch = Scratch::new("width");
    setup(&scratch);
    let mut pager = Pager::open(&scratch.0).unwrap();
    pager.begin().unwrap();
    let table = Table::find(&read_schema(&mut pager).unwrap(), "t").unwrap();
    let root = table.indexes[0].root_page;
    // The index has one value for each entry. This entry has two.
    let key = [Value::Integer(7), Value::Integer(1), Value::Integer(9000)];
    assert!(insert_index_key(&mut pager, root, &key).unwrap());
    let seven = row(Value::Integer(7));
    let error = find_unique_conflicts(&mut pager, &table, &seven, None).unwrap_err();
    assert!(matches!(error, Error::Corrupt(_)), "{error}");
    let error = insert_keys(&mut pager, &table, &seven, 5000, false).unwrap_err();
    assert!(matches!(error, Error::Corrupt(_)), "{error}");
    // Another value is not affected.
    assert_eq!(conflicts(&mut pager, &table, 8, None), [8]);
}

#[test]
fn a_table_with_rowids_out_of_order_is_corrupt_not_a_lost_row() {
    use crate::btree::TablePage;

    let scratch = Scratch::new("order-table");
    {
        let mut db = Database::open(&scratch.0).unwrap();
        db.query("CREATE TABLE t(a, b); INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z')")
            .unwrap();
    }
    // Put the rows of the one leaf page in the order 3, 1, 2.
    let mut pager = Pager::open(&scratch.0).unwrap();
    pager.begin().unwrap();
    let table = Table::find(&read_schema(&mut pager).unwrap(), "t").unwrap();
    let number = table.root_page;
    let bytes = pager.read_page(number).unwrap();
    let size = pager.usable_size();
    let mut page = TablePage::parse(&bytes, number, size).unwrap();
    if let TablePage::Leaf(cells) = &mut page {
        cells.rotate_right(1);
    }
    let page = page.encode(number, bytes.len(), size);
    pager.write_page(number, page.unwrap()).unwrap();
    pager.commit().unwrap();
    drop(pager);

    let mut db = Database::open(&scratch.0).unwrap();
    // The search does not find the row 1 where it is: the insert is refused.
    let error = db
        .query("INSERT INTO t(rowid, a) VALUES (1, 'n')")
        .unwrap_err();
    assert!(matches!(error, Error::Corrupt(_)), "{error}");
    // A new rowid has a place. Each statement ends, with a row or an error.
    let _ = db.query("INSERT INTO t(rowid, a) VALUES (10, 'n')");
    let _ = db.query("INSERT OR REPLACE INTO t(rowid, a) VALUES (2, 'n')");
    let _ = db.query("UPDATE t SET b = 'u'");
    let _ = db.query("DELETE FROM t WHERE a = 'n'");
}
