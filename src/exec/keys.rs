//! The index keys of a table row. An `INSERT`, `DELETE` or `UPDATE` keeps
//! each index of `CREATE INDEX` correct with these functions.

use std::cmp::Ordering;

use super::index::unique_failed;
use super::table::{Table, TableIndex};
use crate::btree::{compare_index_keys, delete_index_key, insert_index_key, IndexCursor};
use crate::error::{Error, Result};
use crate::sql::ConflictAction;
use crate::storage::Pager;
use crate::value::Value;

/// The key of `index` for a row: the indexed values, then the rowid.
fn index_key(index: &TableIndex, row: &[Value], rowid: i64) -> Vec<Value> {
    let mut key: Vec<Value> = index.columns.iter().map(|c| row[*c].clone()).collect();
    key.push(Value::Integer(rowid));
    key
}

/// Search `index` for the entries whose indexed values equal `values`. The
/// entries come in index order, as their rowids. The search reads one path of
/// the tree and then the equal entries. The comparison is the one that sorts
/// the index, so a probe is not converted. An equal entry with another number
/// of values is a damaged index.
fn equal_entries(pager: &mut Pager, root: u32, values: &[Value]) -> Result<Vec<i64>> {
    let mut cursor = IndexCursor::new(root);
    cursor.seek(pager, values, &[])?;
    let mut rowids = Vec::new();
    while let Some((stored, rowid)) = cursor.next_entry(pager)? {
        if compare_index_keys(&stored, values, &[]) != Ordering::Equal {
            break;
        }
        if stored.len() != values.len() {
            return Err(Error::Corrupt(format!(
                "the index with root page {root} has an entry of {} values, not {}",
                stored.len(),
                values.len()
            )));
        }
        rowids.push(rowid);
    }
    Ok(rowids)
}

/// Add the keys of a row to each index. `row` has one value per column, with
/// the rowid in the place of the rowid alias column. `checked` is true when
/// the caller searched the `UNIQUE` indexes for a conflict already (see
/// `find_unique_conflicts`) and removed or refused each one: then the keys
/// are new. Else a `UNIQUE` index is searched here, and a conflict is an
/// error.
pub(super) fn insert_keys(
    pager: &mut Pager,
    table: &Table,
    row: &[Value],
    rowid: i64,
    checked: bool,
) -> Result<()> {
    for index in &table.indexes {
        let key = index_key(index, row, rowid);
        let values = &key[..index.columns.len()];
        // A NULL is never equal to another value, so it never conflicts.
        let nulls = values.contains(&Value::Null);
        if !checked
            && index.unique
            && !nulls
            && !equal_entries(pager, index.root_page, values)?.is_empty()
        {
            return Err(unique_failed(table, &index.columns));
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
        for rowid in equal_entries(pager, index.root_page, &values)? {
            if except != Some(rowid) {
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
