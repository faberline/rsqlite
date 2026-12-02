//! `CREATE VIEW` and `DROP VIEW`: a view has a row in the schema table and
//! no pages. A query that reads it runs its stored `SELECT`.

use super::select::{run_select_in, Rows};
use crate::btree::{delete_row, insert_row, max_rowid};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
use crate::sql::{parse_statement, CreateView, DropView, Statement};
use crate::storage::Pager;
use crate::value::Value;

/// Run a `CREATE VIEW`.
pub(crate) fn run_create_view(pager: &mut Pager, create: &CreateView) -> Result<()> {
    let name = &create.name;
    let reserved = name
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case("sqlite_"));
    if reserved {
        let message = format!("object name reserved for internal use: {name}");
        return Err(Error::Sql(message));
    }
    let entries = read_schema(pager)?;
    let taken = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(name) && e.kind != ObjectKind::Trigger);
    if let Some(entry) = taken {
        match entry.kind {
            ObjectKind::Table if create.if_not_exists => return Ok(()),
            ObjectKind::View if create.if_not_exists => return Ok(()),
            ObjectKind::Table => return Err(Error::Sql(format!("table {name} already exists"))),
            ObjectKind::View => return Err(Error::Sql(format!("view {name} already exists"))),
            ObjectKind::Index => {
                return Err(Error::Sql(format!(
                    "there is already an index named {name}"
                )));
            }
            ObjectKind::Trigger => {}
        }
    }
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("view"),
        text(name),
        text(name),
        Value::Integer(0),
        text(&create.sql),
    ];
    let rowid = max_rowid(pager, SCHEMA_ROOT_PAGE)?.map_or(1, |max| max + 1);
    insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    pager.change_schema_cookie()
}

/// Run a `DROP VIEW`: its row leaves the schema.
pub(crate) fn run_drop_view(pager: &mut Pager, drop: &DropView) -> Result<()> {
    let entries = read_schema(pager)?;
    let name = &drop.name;
    let found = entries
        .iter()
        .find(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(name));
    if let Some(entry) = found {
        delete_row(pager, SCHEMA_ROOT_PAGE, entry.rowid)?;
        return pager.change_schema_cookie();
    }
    let is_table = entries
        .iter()
        .any(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(name));
    if is_table {
        return Err(Error::Sql(format!("use DROP TABLE to delete table {name}")));
    }
    if drop.if_exists {
        return Ok(());
    }
    Err(Error::Sql(format!("no such view: {name}")))
}

/// The columns and rows of a view, for a query that reads it. `stack` holds
/// the views that are being run now, to refuse a view that reads itself.
pub(super) fn view_rows(
    pager: &mut Pager,
    entry: &SchemaEntry,
    stack: &mut Vec<String>,
) -> Result<(Vec<String>, Rows)> {
    if stack
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&entry.name))
    {
        return Err(Error::Sql(format!(
            "view {} is circularly defined",
            entry.name
        )));
    }
    let corrupt = || {
        Error::Corrupt(format!(
            "the view {} has no CREATE VIEW statement",
            entry.name
        ))
    };
    let sql = entry.sql.as_deref().ok_or_else(corrupt)?;
    let Some((Statement::CreateView(create), _)) = parse_statement(sql, 0)? else {
        return Err(corrupt());
    };
    stack.push(entry.name.clone());
    let outcome = run_select_in(pager, &create.select, stack);
    stack.pop();
    // The reference program names a missing table of a view with its schema.
    let result = outcome.map_err(|error| match error {
        Error::Sql(message) => match message.strip_prefix("no such table: ") {
            Some(table) if !table.contains('.') => {
                Error::Sql(format!("no such table: main.{table}"))
            }
            _ => Error::Sql(message),
        },
        other => other,
    })?;
    if !create.columns.is_empty() && create.columns.len() != result.columns.len() {
        return Err(Error::Sql(format!(
            "expected {} columns for '{}' but got {}",
            create.columns.len(),
            entry.name,
            result.columns.len()
        )));
    }
    let names = if create.columns.is_empty() {
        result.columns
    } else {
        create.columns
    };
    let rows = result
        .rows
        .into_iter()
        .enumerate()
        .map(|(index, row)| (index as i64 + 1, row))
        .collect();
    Ok((names, rows))
}
