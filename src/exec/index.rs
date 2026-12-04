//! `CREATE INDEX` and `DROP INDEX`: an index B-tree and its row in the
//! schema table.

use std::cmp::Ordering;

use super::compare::compare_values;
use super::table::{is_temp_schema_name, Table};
use crate::btree::{
    delete_row, free_index_tree, insert_index_key, insert_row, max_rowid, IndexPage, TableCursor,
};
use crate::error::{Error, Result};
use crate::format::{decode_record, encode_record};
use crate::schema::{read_schema, ObjectKind, SCHEMA_ROOT_PAGE};
use crate::sql::{CreateIndex, DropIndex};
use crate::storage::Pager;
use crate::value::Value;

/// Run a `CREATE INDEX`.
pub(crate) fn run_create_index(pager: &mut Pager, create: &CreateIndex) -> Result<()> {
    let name = &create.name;
    let reserved = name
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case("sqlite_"));
    if reserved {
        let message = format!("object name reserved for internal use: {name}");
        return Err(Error::Sql(message));
    }
    let entries = read_schema(pager)?;
    let is_schema = |other: &str| {
        other.eq_ignore_ascii_case("sqlite_schema")
            || other.eq_ignore_ascii_case("sqlite_master")
            || is_temp_schema_name(other)
    };
    if is_schema(&create.table) {
        let message = format!("table {} may not be indexed", create.table);
        return Err(Error::Sql(message));
    }
    // The reference program names the schema of a missing table: `main.t`.
    let missing = format!("no such table: {}", create.table);
    let table = Table::find(&entries, &create.table).map_err(|error| {
        let named = format!("no such table: main.{}", create.table);
        if error.to_string() == missing {
            Error::Sql(named)
        } else {
            error
        }
    })?;
    // A trigger can have the same name as an index; it is not a clash.
    let taken = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(name) && e.kind != ObjectKind::Trigger);
    if let Some(entry) = taken {
        if entry.kind != ObjectKind::Index {
            return Err(Error::Sql(format!("there is already a table named {name}")));
        }
        if create.if_not_exists {
            return Ok(());
        }
        return Err(Error::Sql(format!("index {name} already exists")));
    }
    let mut positions = Vec::with_capacity(create.columns.len());
    for column in &create.columns {
        let position = table
            .column_index(column)
            .ok_or_else(|| Error::Sql(format!("no such column: {column}")))?;
        positions.push(position);
    }

    // The keys: the values of the indexed columns, and the rowid last.
    let encoding = pager.header().text_encoding;
    let mut keys: Vec<Vec<Value>> = Vec::new();
    let mut cursor = TableCursor::new(table.root_page);
    while let Some((rowid, payload)) = cursor.next_row(pager)? {
        let row = table.row(rowid, decode_record(&payload, encoding)?)?;
        let mut key: Vec<Value> = positions.iter().map(|p| row[*p].clone()).collect();
        key.push(Value::Integer(rowid));
        keys.push(key);
    }
    if create.unique {
        check_unique(&table, &positions, &keys)?;
    }

    let root = pager.allocate_page()?;
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    let empty = IndexPage::Leaf(Vec::new()).encode(root, size, usable);
    pager.write_page(root, empty.unwrap_or_default())?;
    for key in &keys {
        // Each key has a rowid of its own, so the key is new.
        insert_index_key(pager, root, key)?;
    }

    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("index"),
        text(name),
        text(&table.name),
        Value::Integer(i64::from(root)),
        text(&create.sql),
    ];
    let rowid = max_rowid(pager, SCHEMA_ROOT_PAGE)?.map_or(1, |max| max + 1);
    insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    pager.change_schema_cookie()
}

/// The error of a `UNIQUE` index whose two rows have equal values. A NULL is
/// never equal to another value, so rows with a NULL are not compared.
fn check_unique(table: &Table, positions: &[usize], keys: &[Vec<Value>]) -> Result<()> {
    let width = positions.len();
    let mut values: Vec<&[Value]> = keys
        .iter()
        .map(|key| &key[..width])
        .filter(|key| key.iter().all(|value| *value != Value::Null))
        .collect();
    values.sort_by(|a, b| compare_row(a, b));
    if values
        .windows(2)
        .any(|pair| compare_row(pair[0], pair[1]) == Ordering::Equal)
    {
        return Err(unique_failed(table, positions));
    }
    Ok(())
}

/// The error of a `UNIQUE` index over the columns `positions` of `table`.
pub(super) fn unique_failed(table: &Table, positions: &[usize]) -> Error {
    let list: Vec<String> = positions
        .iter()
        .map(|p| format!("{}.{}", table.name, table.columns[*p].name))
        .collect();
    Error::Sql(format!("UNIQUE constraint failed: {}", list.join(", ")))
}

/// The order of two keys of the same width, column by column.
fn compare_row(a: &[Value], b: &[Value]) -> Ordering {
    a.iter()
        .zip(b)
        .map(|(x, y)| compare_values(x, y))
        .find(|order| *order != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

/// Run a `DROP INDEX`: its pages are freed and its row leaves the schema.
pub(crate) fn run_drop_index(pager: &mut Pager, drop: &DropIndex) -> Result<()> {
    let entries = read_schema(pager)?;
    let found = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Index && e.name.eq_ignore_ascii_case(&drop.name));
    let Some(entry) = found else {
        if drop.if_exists {
            return Ok(());
        }
        return Err(Error::Sql(format!("no such index: {}", drop.name)));
    };
    // An automatic index (for a UNIQUE or PRIMARY KEY constraint) has no SQL
    // text in its schema row; the reference refuses to drop it.
    if entry.sql.is_none() {
        return Err(Error::Sql(
            "index associated with UNIQUE or PRIMARY KEY constraint cannot be dropped".into(),
        ));
    }
    free_index_tree(pager, entry.root_page)?;
    delete_row(pager, SCHEMA_ROOT_PAGE, entry.rowid)?;
    pager.change_schema_cookie()
}
