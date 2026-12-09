//! The index keys of a table row. An `INSERT`, `DELETE` or `UPDATE` keeps
//! each index of `CREATE INDEX` correct with these functions.

use std::cmp::Ordering;

use super::compare::compare_values;
use super::index::unique_failed;
use super::table::{Table, TableIndex};
use crate::btree::{delete_index_key, insert_index_key, IndexCursor};
use crate::error::Result;
use crate::sql::ConflictAction;
use crate::storage::Pager;
use crate::value::Value;

/// The key of `index` for a row: the indexed values, then the rowid.
fn index_key(index: &TableIndex, row: &[Value], rowid: i64) -> Vec<Value> {
    let mut key: Vec<Value> = index.columns.iter().map(|c| row[*c].clone()).collect();
    key.push(Value::Integer(rowid));
    key
}

/// Add the keys of a row to each index. `row` has one value per column, with
/// the rowid in the place of the rowid alias column.
pub(super) fn insert_keys(
    pager: &mut Pager,
    table: &Table,
    row: &[Value],
    rowid: i64,
) -> Result<()> {
    for index in &table.indexes {
        let key = index_key(index, row, rowid);
        let values = &key[..index.columns.len()];
        // A NULL is never equal to another value, so it never conflicts.
        if index.unique && values.iter().all(|value| *value != Value::Null) {
            let mut cursor = IndexCursor::new(index.root_page);
            while let Some((stored, _)) = cursor.next_entry(pager)? {
                let same = stored.len() == values.len()
                    && stored
                        .iter()
                        .zip(values)
                        .all(|(a, b)| compare_values(a, b) == Ordering::Equal);
                if same {
                    return Err(unique_failed(table, &index.columns));
                }
            }
        }
        insert_index_key(pager, index.root_page, &key)?;
    }
    Ok(())
}

/// One conflict in a `UNIQUE` index: the rowid of the other row, the index
/// columns and the `ON CONFLICT` action of the index.
pub(super) type IndexConflict = (i64, Vec<usize>, Option<ConflictAction>);

/// The rows of the table that conflict with `row` in a `UNIQUE` index: for
/// each unique index whose indexed values are all not NULL, the rowid of each
/// entry with equal values, except the rowid `except`, with the index columns
/// and the index's own `ON CONFLICT` action. A rowid that matches two indexes
/// is listed once for each index: each index has its own action, also when
/// two indexes have the same columns.
/// The indexes come in SQLite's order of the checks: the index made last
/// comes first (`Table::indexes` is in the order of creation).
pub(super) fn find_unique_conflicts(
    pager: &mut Pager,
    table: &Table,
    row: &[Value],
    except: Option<i64>,
) -> Result<Vec<IndexConflict>> {
    let mut found: Vec<IndexConflict> = Vec::new();
    for index in table.indexes.iter().rev() {
        let values: Vec<Value> = index.columns.iter().map(|c| row[*c].clone()).collect();
        if !index.unique || values.contains(&Value::Null) {
            continue;
        }
        let mut cursor = IndexCursor::new(index.root_page);
        while let Some((stored, rowid)) = cursor.next_entry(pager)? {
            let same = stored.len() == values.len()
                && stored
                    .iter()
                    .zip(&values)
                    .all(|(a, b)| compare_values(a, b) == Ordering::Equal);
            if same && except != Some(rowid) {
                found.push((rowid, index.columns.clone(), index.conflict));
            }
        }
    }
    Ok(found)
}

/// Remove the keys of a row from each index. `row` as in `insert_keys`.
pub(super) fn delete_keys(
    pager: &mut Pager,
    table: &Table,
    row: &[Value],
    rowid: i64,
) -> Result<()> {
    for index in &table.indexes {
        delete_index_key(pager, index.root_page, &index_key(index, row, rowid))?;
    }
    Ok(())
}
