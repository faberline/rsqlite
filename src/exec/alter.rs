//! `ALTER TABLE ... RENAME TO`: the schema rows of the table and of its
//! indexes get the new name. The pages and the rows of the table do not move.

use crate::btree::{delete_row, insert_row};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SCHEMA_ROOT_PAGE};
use crate::sql::{rename_table_in_sql, AlterAction, AlterTable};
use crate::storage::Pager;
use crate::value::Value;

/// Run an `ALTER TABLE ... RENAME TO`.
pub(crate) fn run_alter_table(pager: &mut Pager, alter: &AlterTable) -> Result<()> {
    let AlterAction::RenameTo(new_name) = &alter.action;
    // The reference reports the schema table under its other name.
    let old_name = &alter.table;
    if old_name.eq_ignore_ascii_case("sqlite_schema")
        || old_name.eq_ignore_ascii_case("sqlite_master")
    {
        return Err(Error::Sql("table sqlite_master may not be altered".into()));
    }
    let entries = read_schema(pager)?;
    let table = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(old_name));
    let Some(table) = table else {
        return Err(Error::Sql(format!("no such table: {old_name}")));
    };
    if new_name
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case("sqlite_"))
    {
        return Err(Error::Sql(format!(
            "object name reserved for internal use: {new_name}"
        )));
    }
    let taken = entries.iter().any(|e| {
        matches!(
            e.kind,
            ObjectKind::Table | ObjectKind::Index | ObjectKind::View
        ) && e.name.eq_ignore_ascii_case(new_name)
    });
    if taken {
        return Err(Error::Sql(format!(
            "there is already another table or index with this name: {new_name}"
        )));
    }
    // rsqlite does not rewrite the SQL text of a view or a trigger.
    let has_view_or_trigger = entries
        .iter()
        .any(|e| matches!(e.kind, ObjectKind::View | ObjectKind::Trigger));
    if has_view_or_trigger {
        return Err(Error::Unsupported(
            "ALTER TABLE RENAME TO in a database with a view or a trigger".into(),
        ));
    }

    let text = |text: &str| Value::Text(text.to_string());
    let mut rows = Vec::new();
    let table_row = [
        text("table"),
        text(new_name),
        text(new_name),
        Value::Integer(i64::from(table.root_page)),
        renamed_sql(table.sql.as_deref(), new_name)?,
    ];
    rows.push((table.rowid, table_row));

    let indexes = entries
        .iter()
        .filter(|e| e.kind == ObjectKind::Index && e.table_name.eq_ignore_ascii_case(&table.name));
    for index in indexes {
        // An automatic index (no SQL text) is named after its table: `sqlite_autoindex_<table>_<n>`.
        let prefix = format!("sqlite_autoindex_{}_", table.name);
        let index_name = match index.name.strip_prefix(&prefix) {
            Some(rest) if index.sql.is_none() => format!("sqlite_autoindex_{new_name}_{rest}"),
            _ => index.name.clone(),
        };
        let row = [
            text("index"),
            text(&index_name),
            text(new_name),
            Value::Integer(i64::from(index.root_page)),
            renamed_sql(index.sql.as_deref(), new_name)?,
        ];
        rows.push((index.rowid, row));
    }

    // Each row keeps its rowid and its root page; only its name text changes.
    for (rowid, row) in rows {
        delete_row(pager, SCHEMA_ROOT_PAGE, rowid)?;
        insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    }
    pager.change_schema_cookie()
}

/// The SQL text of a schema row with the new table name. An automatic index
/// has no SQL text, so its value is NULL.
fn renamed_sql(sql: Option<&str>, new_name: &str) -> Result<Value> {
    let renamed = sql
        .map(|sql| rename_table_in_sql(sql, new_name))
        .transpose()?;
    Ok(renamed.map_or(Value::Null, Value::Text))
}
