//! The index keys of a table row. An `INSERT`, `DELETE` or `UPDATE` keeps
//! each index of `CREATE INDEX` correct with these functions.

use std::cmp::Ordering;

use super::compare::compare_values;
use super::index::unique_failed;
use super::table::{Table, TableIndex};
use crate::btree::{delete_index_key, insert_index_key, IndexCursor};
use crate::error::Result;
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

/// The rows of the table that conflict with `row` in a `UNIQUE` index: for
/// each unique index whose indexed values are all not NULL, the rowid of each
/// entry with equal values, except the rowid `except`. Each rowid is listed
/// once, with the columns of the first index that it matches.
pub(super) fn find_unique_conflicts(
    pager: &mut Pager,
    table: &Table,
    row: &[Value],
    except: Option<i64>,
) -> Result<Vec<(i64, Vec<usize>)>> {
    let mut found: Vec<(i64, Vec<usize>)> = Vec::new();
    for index in &table.indexes {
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
            if same && except != Some(rowid) && !found.iter().any(|(seen, _)| *seen == rowid) {
                found.push((rowid, index.columns.clone()));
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
