//! `ALTER TABLE ... RENAME TO`: the schema rows of the table and of its
//! indexes get the new name. The rows keep their rowid and their root page.

use crate::btree::{delete_row, insert_row};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
use crate::sql::{rename_table_in_sql, AlterAction, AlterTable};
use crate::storage::Pager;
use crate::value::Value;

/// Run an `ALTER TABLE ... RENAME TO`. The errors come in the order of the
/// reference: no such table, the new name is taken, the table may not be
/// altered, and the new name is reserved.
pub(crate) fn run_alter_table(pager: &mut Pager, alter: &AlterTable) -> Result<()> {
    let AlterAction::RenameTo(new_name) = &alter.action;
    let old_name = &alter.table;
    let entries = read_schema(pager)?;
    // The schema table is not a row of itself, but it has two names.
    let table = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(old_name));
    if table.is_none() && !is_schema_table(old_name) {
        return Err(Error::Sql(format!("no such table: {old_name}")));
    }
    let taken = entries.iter().any(|e| {
        matches!(
            e.kind,
            ObjectKind::Table | ObjectKind::Index | ObjectKind::View
        ) && e.name.eq_ignore_ascii_case(new_name)
    });
    if taken || is_schema_table(new_name) {
        return Err(Error::Sql(format!(
            "there is already another table or index with this name: {new_name}"
        )));
    }
    let Some(table) = table else {
        return Err(Error::Sql("table sqlite_master may not be altered".into()));
    };
    if is_internal(&table.name) {
        return Err(Error::Sql(format!(
            "table {} may not be altered",
            table.name
        )));
    }
    if is_internal(new_name) {
        return Err(Error::Sql(format!(
            "object name reserved for internal use: {new_name}"
        )));
    }
    // rsqlite does not rewrite the text of a view or a trigger, and it does
    // not keep the sequence of an AUTOINCREMENT table.
    if entries
        .iter()
        .any(|e| matches!(e.kind, ObjectKind::View | ObjectKind::Trigger))
    {
        return Err(Error::Unsupported(
            "ALTER TABLE RENAME TO in a database with a view or a trigger".into(),
        ));
    }
    if entries
        .iter()
        .any(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case("sqlite_sequence"))
    {
        return Err(Error::Unsupported(
            "ALTER TABLE RENAME TO in a database with AUTOINCREMENT".into(),
        ));
    }

    // All the new rows are made before the first write, so an error leaves
    // the schema as it was.
    let indexes = entries
        .iter()
        .filter(|e| e.kind == ObjectKind::Index && e.table_name.eq_ignore_ascii_case(&table.name));
    let changed = std::iter::once(table)
        .chain(indexes)
        .map(|entry| renamed(entry, &table.name, new_name))
        .collect::<Result<Vec<_>>>()?;
    for row in &changed {
        delete_row(pager, SCHEMA_ROOT_PAGE, row.rowid)?;
        insert_row(
            pager,
            SCHEMA_ROOT_PAGE,
            row.rowid,
            &encode_record(&schema_values(row)),
        )?;
    }
    pager.change_schema_cookie()
}

/// The schema row of `entry` after the table `old` is renamed to `new`.
fn renamed(entry: &SchemaEntry, old: &str, new: &str) -> Result<SchemaEntry> {
    let mut row = entry.clone();
    row.table_name = new.to_string();
    if entry.kind == ObjectKind::Table {
        row.name = new.to_string();
    } else if entry.sql.is_none() {
        // An automatic index is named after its table: `sqlite_autoindex_<table>_<n>`.
        if let Some(number) = entry.name.strip_prefix(&format!("sqlite_autoindex_{old}_")) {
            row.name = format!("sqlite_autoindex_{new}_{number}");
        }
    }
    if let Some(sql) = &entry.sql {
        row.sql = Some(rename_table_in_sql(sql, old, new)?);
    }
    Ok(row)
}

/// The five values of a schema row of a table or an index.
fn schema_values(row: &SchemaEntry) -> [Value; 5] {
    let kind = if row.kind == ObjectKind::Table {
        "table"
    } else {
        "index"
    };
    let sql = match &row.sql {
        Some(sql) => Value::Text(sql.clone()),
        None => Value::Null,
    };
    [
        Value::Text(kind.into()),
        Value::Text(row.name.clone()),
        Value::Text(row.table_name.clone()),
        Value::Integer(i64::from(row.root_page)),
        sql,
    ]
}

/// The names of the schema table, which the reference reports under both.
fn is_schema_table(name: &str) -> bool {
    name.eq_ignore_ascii_case("sqlite_schema") || name.eq_ignore_ascii_case("sqlite_master")
}

/// The names that the reference keeps for itself: `sqlite_` and then anything.
fn is_internal(name: &str) -> bool {
    name.as_bytes()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"sqlite_"))
}
